//! The MICA connection as a process of a body: it takes what the launcher gave it and runs the plugin.

use std::process::ExitCode;

use adam_sdk::link::Link;
use adam_sdk::start::Started;

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            adam_mica_link::log::line(format_args!("adam-mica: {error}"));
            ExitCode::FAILURE
        }
    }
}

fn start() -> Result<(), Box<dyn std::error::Error>> {
    // First of all, before anything else opens a file.
    let started = Started::take()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let link = Link::words(started.main, started.halt)?;
        Ok(adam_mica_link::plugin::run(link, &started.part).await?)
    })
}
