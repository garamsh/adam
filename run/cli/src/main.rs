//! The command `adam` runs one body on this machine and talks to it.

use std::io::{self, Write as _};
use std::process::ExitCode;

use adam_cli::App;

fn main() -> ExitCode {
    let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
        return failed("find the home folder: $HOME is not defined");
    };
    let executable = match std::env::current_exe() {
        Ok(executable) => executable,
        Err(why) => return failed(&format!("find this program: {why}")),
    };
    let mut app = App {
        executable,
        bubblewrap: "/usr/bin/bwrap".into(),
        out: Box::new(io::stdout()),
        err: Box::new(io::stderr()),
        home: home.into(),
        state_home: std::env::var_os("XDG_STATE_HOME")
            .unwrap_or_default()
            .into(),
        version: option_env!("ADAM_VERSION").unwrap_or("of an unknown version"),
        timing: adam_cli::Timing::default(),
    };
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(why) => return failed(&why.to_string()),
    };
    match runtime.block_on(app.run(&arguments)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => failed(&why.to_string()),
    }
}

fn failed(why: &str) -> ExitCode {
    // A terminal that cannot be written changes nothing of how it ends.
    let _ = writeln!(io::stderr(), "adam: {why}");
    ExitCode::FAILURE
}
