//! The rules checker as a process of a body: it takes what the launcher gave it and runs the plugin.

use std::process::ExitCode;

use adam_sdk::start::Inherited;

fn main() -> ExitCode {
    // First of all, before anything else opens a file.
    let inherited = match Inherited::take() {
        Ok(inherited) => inherited,
        Err(error) => {
            adam_rules::log::line(format_args!(
                "adam-rules: not started by a launcher: {error}"
            ));
            return ExitCode::FAILURE;
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let ran = match runtime {
        Ok(runtime) => runtime.block_on(adam_rules::plugin::run(inherited)),
        Err(error) => Err(error.into()),
    };
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            adam_rules::log::line(format_args!("adam-rules: {error}"));
            ExitCode::FAILURE
        }
    }
}
