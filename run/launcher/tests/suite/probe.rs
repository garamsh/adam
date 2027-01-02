//! The plugin that the suite has started: it tells what it finds in its box and does what the suite
//! asks, over the main socket and with messages of its own.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use adam_contract::launcher::v1beta2::{LauncherToSandbox, SandboxToLauncher};
use adam_sdk::start::Started as Inherited;
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::Failure;
use crate::place::{connect, receive, send};

/// The argument with which the test program is the probe.
pub const WORD: &str = "probe-v2";

/// What the probe is to do.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Order {
    /// One of them.
    #[prost(oneof = "Do", tags = "1, 2, 3")]
    pub what: Option<Do>,
}

/// One thing to do.
#[derive(Clone, PartialEq, prost::Oneof)]
pub enum Do {
    /// Run this with `sh -c` and tell what it printed.
    #[prost(string, tag = "1")]
    Script(String),
    /// End with this status.
    #[prost(int32, tag = "2")]
    Exit(i32),
    /// Send this to the endpoint `boxes`. Its answers and events are told as they come.
    #[prost(message, tag = "3")]
    Sandbox(SandboxToLauncher),
}

/// What the probe tells.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Told {
    /// One of them.
    #[prost(oneof = "Found", tags = "1, 2, 3")]
    pub what: Option<Found>,
}

/// One thing told.
#[derive(Clone, PartialEq, prost::Oneof)]
pub enum Found {
    /// First of all: what the process was started with.
    #[prost(message, tag = "1")]
    Start(Started),
    /// What a script printed.
    #[prost(string, tag = "2")]
    Printed(String),
    /// From the launcher.
    #[prost(message, tag = "3")]
    Sandbox(LauncherToSandbox),
}

/// What the process was started with.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Started {
    /// The numbers of the descriptors that were open.
    #[prost(uint32, repeated, tag = "1")]
    pub descriptors: Vec<u32>,
    /// The environment.
    #[prost(btree_map = "string, string", tag = "2")]
    pub environment: BTreeMap<String, String>,
    /// The name in the start information.
    #[prost(string, tag = "3")]
    pub name: String,
    /// The key, if there is one.
    #[prost(string, optional, tag = "4")]
    pub key: Option<String>,
    /// The line about core files in `/proc/self/limits`.
    #[prost(string, tag = "5")]
    pub core_limit: String,
}

fn descriptors() -> io::Result<Vec<u32>> {
    let own = std::fs::read_dir("/proc/self/fd")?;
    let numbers: Vec<u32> = own
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    // The one that read the folder is closed again by now.
    Ok(numbers
        .into_iter()
        .filter(|number| std::fs::symlink_metadata(format!("/proc/self/fd/{number}")).is_ok())
        .collect())
}

/// Runs the probe until the suite closes the socket.
pub fn run() -> Result<(), Failure> {
    let mut open = descriptors()?;
    open.sort_unstable();
    let limits = std::fs::read_to_string("/proc/self/limits")?;
    let inherited = Inherited::take()?;
    let started = Started {
        descriptors: open,
        environment: std::env::vars().collect(),
        key: inherited.key.map(|key| key.expose().to_owned()),
        core_limit: limits
            .lines()
            .find(|line| line.starts_with("Max core file size"))
            .unwrap_or_default()
            .to_owned(),
        name: inherited.part.name.clone(),
    };
    let boxes = inherited.part.endpoints.get("boxes").map(PathBuf::from);
    inherited.main.set_nonblocking(true)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(obey(inherited.main, started, boxes))
}

async fn obey(
    main: std::os::unix::net::UnixStream,
    started: Started,
    boxes: Option<PathBuf>,
) -> Result<(), Failure> {
    let main = Arc::new(UnixStream::from_std(main)?);
    let to_suite = Arc::clone(&main);
    let (tell, mut told) = mpsc::unbounded_channel::<Found>();
    tokio::spawn(async move {
        while let Some(found) = told.recv().await {
            let told = Told { what: Some(found) };
            if send(&to_suite, &told, &[]).await.is_err() {
                return;
            }
        }
    });
    let _ = tell.send(Found::Start(started));
    let mut launcher: Option<Arc<UnixStream>> = None;
    while let Some((order, _)) = receive::<Order>(&main).await? {
        match order.what {
            Some(Do::Script(script)) => {
                let output = tokio::process::Command::new("/bin/sh")
                    .args(["-c", &script])
                    .stdin(Stdio::null())
                    .stderr(Stdio::inherit())
                    .output()
                    .await?;
                let text = String::from_utf8_lossy(&output.stdout).into_owned();
                let _ = tell.send(Found::Printed(text));
            }
            Some(Do::Exit(status)) => std::process::exit(status),
            Some(Do::Sandbox(request)) => {
                let sent = match &launcher {
                    Some(launcher) => send(launcher, &request, &[]).await.is_ok(),
                    None => false,
                };
                if !sent {
                    let path = boxes
                        .as_ref()
                        .ok_or_else(|| Failure("no endpoint `boxes`".to_owned()))?;
                    let socket = Arc::new(connect(path).await?);
                    let (from, tell) = (Arc::clone(&socket), tell.clone());
                    tokio::spawn(async move {
                        while let Ok(Some((message, _))) =
                            receive::<LauncherToSandbox>(&from).await
                        {
                            let _ = tell.send(Found::Sandbox(message));
                        }
                    });
                    send(&socket, &request, &[]).await?;
                    launcher = Some(socket);
                }
            }
            None => {}
        }
    }
    Ok(())
}
