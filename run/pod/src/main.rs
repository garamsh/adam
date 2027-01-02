//! `adam-wrapper`, the first process of a plugin container in a cluster. The launcher of the Pod has
//! it start and end the plugin.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use adam_pod::{Config, VERB, waits};
use tokio::signal::unix::{SignalKind, signal};

const USAGE: &str = "\
adam-wrapper --plugin <name> --socket <path> [flags]
  --plugin <name>      the plugin of this container
  --socket <path>      the launcher's socket for this container
  --gateway <path>     the gateway's socket, where the plugin's box names hosts
  --ca <path>          the file with the gateway's CA, where the box has a secret
  --key <name=path>    a file with a brain's key";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args.first().is_some_and(|first| first == VERB) {
        return ExitCode::from(u8::try_from(adam_pod::enter()).unwrap_or(1));
    }
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("adam-wrapper: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<OsString>) -> Result<(), String> {
    let config = config(args)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let stop = stop().map_err(|error| format!("watch for signals: {error}"))?;
        adam_pod::run(config, stop)
            .await
            .map_err(|error| error.to_string())
    })
}

/// Ends when the container is to stop.
fn stop() -> io::Result<impl Future<Output = ()>> {
    let mut interrupted = signal(SignalKind::interrupt())?;
    let mut terminated = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupted.recv() => {}
            _ = terminated.recv() => {}
        }
    })
}

fn config(args: Vec<OsString>) -> Result<Config, String> {
    let mut config = Config {
        plugin: String::new(),
        socket: PathBuf::new(),
        gateway: None,
        ca: None,
        keys: BTreeMap::new(),
        // This very program, whatever is at its name by now.
        program: PathBuf::from("/proc/self/exe"),
        image: Vec::new(),
        shut_out: waits::SHUT_OUT,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let wrong = || format!("{}: not a flag\n{USAGE}", arg.display());
        let text = arg.to_str().ok_or_else(wrong)?;
        let flag = text
            .strip_prefix("--")
            .or_else(|| text.strip_prefix('-'))
            .ok_or_else(wrong)?;
        let (flag, value) = match flag.split_once('=') {
            Some((flag, value)) => (flag, value.to_owned()),
            None => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--{flag}: it takes a value\n{USAGE}"))?;
                let value = value
                    .into_string()
                    .map_err(|value| format!("{}: not UTF-8", value.display()))?;
                (flag, value)
            }
        };
        match flag {
            "plugin" => config.plugin = value,
            "socket" => config.socket = value.into(),
            "gateway" => config.gateway = Some(value).filter(|v| !v.is_empty()).map(PathBuf::from),
            "ca" => config.ca = Some(value).filter(|v| !v.is_empty()).map(PathBuf::from),
            "key" => {
                let (name, path) = value
                    .split_once('=')
                    .filter(|(name, _)| !name.is_empty())
                    .ok_or("--key: not in the form name=path")?;
                if config.keys.insert(name.to_owned(), path.into()).is_some() {
                    return Err(format!("--key: {name} is there twice"));
                }
            }
            _ => return Err(format!("{arg}: not a flag\n{USAGE}", arg = arg.display())),
        }
    }
    if config.plugin.is_empty() || config.socket.as_os_str().is_empty() {
        return Err(format!("--plugin and --socket have to be there\n{USAGE}"));
    }
    Ok(config)
}
