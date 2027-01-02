//! The connection to one tool server as a program. The launcher starts it as a plugin of the body;
//! it is not run by hand.

use std::process::ExitCode;

use adam_sdk::link::Link;
use adam_sdk::start::Started;
use adam_tools::Settings;
use tokio::signal::unix::{SignalKind, signal};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("adam-tools ended: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let started = Started::take()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        // Before the first word, so that it is heard also while the core has not answered.
        let mut term = signal(SignalKind::terminate())?;
        let serve = async {
            let link = Link::words(started.main, started.halt)?;
            let settings = Settings::read(&started.part)?;
            Ok(adam_tools::run(link, &started.part, settings).await?)
        };
        tokio::select! {
            ended = serve => ended,
            _ = term.recv() => Ok(()),
        }
    })
}
