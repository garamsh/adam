//! The connection to one tool server as a program. The launcher starts it as a plugin of the body;
//! it is not run by hand.

use std::process::ExitCode;

use adam_sdk::start::Inherited;
use adam_tools::Settings;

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
    let inherited = Inherited::take()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let (link, given, _key) = inherited.into_part()?;
        let settings = Settings::read(&given)?;
        Ok(adam_tools::run(link, &given, settings).await?)
    })
}
