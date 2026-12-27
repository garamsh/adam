//! The plugin that the launcher's suite has started: it tells what it finds in its box and does what
//! the suite asks, over the main socket and with messages of its own.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;

use adam_contract::launcher::v1alpha1::{LauncherToSandbox, SandboxToLauncher};
use adam_contract::plugin::v1alpha1::StartInfo;
use adam_sdk::channel::{self, Sender};
use adam_sdk::start::Inherited;
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::fake::FakeError;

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
    /// The start info.
    #[prost(message, optional, tag = "3")]
    pub info: Option<StartInfo>,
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
pub fn run() -> Result<(), FakeError> {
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
        info: Some(inherited.info.clone()),
    };
    let boxes = inherited
        .info
        .endpoints
        .iter()
        .find(|endpoint| endpoint.name == "boxes")
        .map(|endpoint| PathBuf::from(&endpoint.path));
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
) -> Result<(), FakeError> {
    let broken = |error: channel::ChannelError| FakeError::Broken(error.to_string());
    let (mut to_suite, mut orders) = channel::channel::<Told, Order>(UnixStream::from_std(main)?);
    let (tell, mut told) = mpsc::unbounded_channel::<Found>();
    tokio::spawn(async move {
        while let Some(found) = told.recv().await {
            if to_suite.send(&Told { what: Some(found) }).await.is_err() {
                return;
            }
        }
    });
    let _ = tell.send(Found::Start(started));
    let mut launcher: Option<Sender<SandboxToLauncher>> = None;
    while let Some(order) = orders.receive().await.map_err(broken)? {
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
                let sent = match &mut launcher {
                    Some(launcher) => launcher.send(&request).await.is_ok(),
                    None => false,
                };
                if !sent {
                    let path = boxes
                        .as_ref()
                        .ok_or_else(|| FakeError::Broken("no endpoint `boxes`".to_owned()))?;
                    let socket = crate::suite::place::connect(path)
                        .await
                        .map_err(|failure| FakeError::Broken(failure.0))?;
                    let (mut sender, mut receiver) =
                        channel::channel::<SandboxToLauncher, LauncherToSandbox>(socket);
                    let tell = tell.clone();
                    tokio::spawn(async move {
                        while let Ok(Some(message)) = receiver.receive().await {
                            let _ = tell.send(Found::Sandbox(message));
                        }
                    });
                    sender.send(&request).await.map_err(broken)?;
                    launcher = Some(sender);
                }
            }
            None => {}
        }
    }
    Ok(())
}
