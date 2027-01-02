//! The core program: `adam-core-linux [--dir] <body folder> [--parent-fd <number>]`. It keeps the body's store in the
//! folder, serves the body's contract on `body.sock` there, and starts the parts through the launcher that listens
//! on `launcher.sock` there. It ends its parts and then itself on `SIGTERM`, on `SIGINT`, and when the other end of
//! the pipe at `--parent-fd` closes.

mod stop;

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;

use adam_core_linux::body::{self, serve};
use adam_core_linux::launcher::Launcher;
use adam_core_linux::parts;
use adam_core_linux::way::Run;
use tokio::runtime::Builder;

const USAGE: &str = "usage: adam-core-linux [--dir] <body folder> [--parent-fd <number>]";

fn main() -> ExitCode {
    let Some((folder, parent)) = arguments(std::env::args_os().skip(1)) else {
        return failed(USAGE);
    };
    // Taken first: nothing else has opened a file yet.
    let parent = match parent.map(stop::parent_pipe).transpose() {
        Ok(parent) => parent,
        Err(why) => return failed(&format!("--parent-fd: {why}")),
    };
    log(&format!(
        "adam-core-linux {}, speaks adam.body.v1beta1, adam.link.v1alpha1, adam.launcher.v1beta2",
        env!("CARGO_PKG_VERSION")
    ));
    match run(&folder, parent) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => failed(&why),
    }
}

/// The folder of the body, which a Pod of v0.1 names with `--dir`, and the number of the parent's
/// pipe.
fn arguments(mut given: impl Iterator<Item = OsString>) -> Option<(PathBuf, Option<RawFd>)> {
    let (mut folder, mut parent) = (None, None);
    while let Some(one) = given.next() {
        if one == "--parent-fd" {
            parent = Some(given.next()?.to_str()?.parse().ok()?);
        } else if one == "--dir" && folder.is_none() {
            folder = Some(PathBuf::from(given.next()?));
        } else if folder.is_none() && !one.as_encoded_bytes().starts_with(b"-") {
            folder = Some(PathBuf::from(one));
        } else {
            return None;
        }
    }
    Some((folder?, parent))
}

fn failed(why: &str) -> ExitCode {
    log(why);
    ExitCode::FAILURE
}

fn log(line: &str) {
    // A log that cannot be written changes nothing of how it ends.
    let _ = writeln!(io::stderr(), "{line}");
}

fn run(folder: &Path, parent: Option<File>) -> Result<(), String> {
    let runtime = Builder::new_current_thread().enable_all().build();
    let serving = runtime.map_err(|error| error.to_string())?;
    // Watched from here on, so that a signal during the start ends the program in order too.
    let stop = {
        let _inside = serving.enter();
        stop::asked(parent).map_err(|error| error.to_string())?
    };
    // Looked for before anything is made in the folder: a folder that is mistyped has no launcher, and is not to
    // become a new body.
    let launcher = folder.join("launcher.sock");
    if !launcher.exists() {
        return Err(format!("no launcher: {} is not there", launcher.display()));
    }
    let run = Run::open(folder, body::kinds).map_err(|error| error.to_string())?;
    let (remote, id) = (run.remote(), run.id());
    let launcher = Launcher::connect(&launcher, remote.clone())
        .map_err(|error| format!("no launcher: {error}"))?;
    let asker = launcher.asker().map_err(|error| error.to_string())?;

    // A thread of its own: starting a part can wait for the one before it to end.
    let runtime = Builder::new_current_thread().enable_time().build();
    let runtime = runtime.map_err(|error| error.to_string())?;
    let configured = remote.configured();
    let parts = thread::spawn(move || runtime.block_on(parts::keep(configured, launcher)));

    let socket = folder.join("body.sock");
    thread::spawn(move || {
        serving.block_on(async {
            tokio::select! {
                served = serve(&socket, remote.clone(), id) => {
                    if let Err(why) = served {
                        log(&format!("body.sock is not served: {why}"));
                    }
                }
                () = stop => {}
            }
        });
        remote.end();
    });

    let ran = run.run(|seen| asker.seen(&seen));
    let ran = ran.map_err(|error| error.to_string());
    // The parts are ended when the loop is gone.
    parts.join().map_err(|_| "the parts were not ended")?;
    ran
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_folder_comes_alone_or_after_dir_and_once() {
        let read = |given: &[&str]| arguments(given.iter().map(OsString::from));
        let body = Some((PathBuf::from("/b"), None));
        assert_eq!(read(&["/b"]), body);
        assert_eq!(read(&["--dir", "/b"]), body);
        let tied = Some((PathBuf::from("/b"), Some(3)));
        assert_eq!(read(&["--dir", "/b", "--parent-fd", "3"]), tied);
        for wrong in [
            &["--dir"][..],
            &["/b", "--dir", "/c"],
            &["--dir", "/b", "/c"],
        ] {
            assert_eq!(read(wrong), None, "{wrong:?}");
        }
    }
}
