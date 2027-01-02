//! The sandbox of a PC as a process of a body. The launcher starts it; it is not for a person to
//! start.

use std::io::{Write as _, stderr};
use std::path::PathBuf;
use std::process::ExitCode;

use adam_sandbox::Settings;
use adam_sdk::link::Link;
use adam_sdk::start::Started;
use rustix::fs::Mode;

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // The launcher keeps what a part says here. Nothing can be done when it cannot be said.
            let _ = writeln!(stderr(), "adam-sandbox: {error}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> Result<(), Box<dyn std::error::Error>> {
    // First of all, before anything else opens a file.
    let started = Started::take()?;
    // What `files` makes is for the user that scripts run as, and readable by others.
    rustix::process::umask(Mode::from_raw_mode(0o022));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let link = Link::words(started.main, started.halt)?;
        let part = started.part;
        let boxes = part.endpoints.get("boxes");
        let boxes = boxes.ok_or("its spec gives it no boxes to open")?;
        let settings = Settings {
            boxes: PathBuf::from(boxes),
            unit: part.name,
        };
        Ok(adam_sandbox::run(link, settings).await?)
    })
}
