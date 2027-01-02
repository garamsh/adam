//! The core program: `adam-core-linux <body folder>`. It keeps the body's store in the folder, serves the body's
//! contract on `body.sock` there, and starts the parts through the launcher that listens on `launcher.sock` there.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;

use adam_core_linux::body::{self, serve};
use adam_core_linux::launcher::Launcher;
use adam_core_linux::parts;
use adam_core_linux::way::Run;
use tokio::runtime::Builder;

fn main() -> ExitCode {
    let folder = std::env::args_os().nth(1).map(PathBuf::from);
    let Some(folder) = folder else {
        return failed("say the folder of the body: adam-core-linux <folder>");
    };
    match run(&folder) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => failed(&why),
    }
}

fn failed(why: &str) -> ExitCode {
    log(why);
    ExitCode::FAILURE
}

fn log(line: &str) {
    // A log that cannot be written changes nothing of how it ends.
    let _ = writeln!(io::stderr(), "{line}");
}

fn run(folder: &Path) -> Result<(), String> {
    let run = Run::open(folder, body::kinds).map_err(|error| error.to_string())?;
    let (remote, id) = (run.remote(), run.id());
    let launcher = Launcher::connect(&folder.join("launcher.sock"), remote.clone())
        .map_err(|error| format!("no launcher: {error}"))?;
    let asker = launcher.asker().map_err(|error| error.to_string())?;

    // A thread of its own: starting a part can wait for the one before it to end.
    let runtime = Builder::new_current_thread().enable_time().build();
    let runtime = runtime.map_err(|error| error.to_string())?;
    let configured = remote.configured();
    let parts = thread::spawn(move || runtime.block_on(parts::keep(configured, launcher)));

    let runtime = Builder::new_current_thread().enable_all().build();
    let runtime = runtime.map_err(|error| error.to_string())?;
    let socket = folder.join("body.sock");
    thread::spawn(move || {
        if let Err(why) = runtime.block_on(serve(&socket, remote.clone(), id)) {
            log(&format!("body.sock is not served: {why}"));
        }
        remote.end();
    });

    let ran = run.run(|seen| asker.seen(&seen));
    let ran = ran.map_err(|error| error.to_string());
    // The parts are ended when the loop is gone.
    parts.join().map_err(|_| "the parts were not ended")?;
    ran
}
