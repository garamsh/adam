//! The suite of the Link contract for a core, against the loop and the ways of this core.
//!
//! The suite starts a program with the streams of two ways, which a core gets from nobody: it makes
//! them and the launcher hands them to the parts. So the program here is this test itself, which
//! copies the bytes between the suite's streams and those that the core made.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::thread;

use adam_conformance_link::inherited;
use adam_conformance_link::subject::Subject;
use adam_conformance_link::suite;
use adam_core_decide::{Joined, Part};
use adam_core_linux::way::Run;

/// The first argument of the program under test.
const AS_CORE: &str = "--as-core";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().is_some_and(|first| first == AS_CORE) {
        let folder = arguments.last().expect("the folder follows --dir");
        core(Path::new(folder)).expect("the core ran");
        return ExitCode::SUCCESS;
    }
    // What `cargo test` passes on: a word chooses the checks with it in their name.
    let only = arguments.iter().find(|word| !word.starts_with('-'));
    let subject = Subject {
        program: std::env::current_exe().expect("this program"),
        arguments: vec![AS_CORE.to_owned()],
    };
    let mut code = ExitCode::SUCCESS;
    for check in suite::core::CHECKS {
        if only.is_some_and(|only| !check.name.contains(only.as_str())) {
            continue;
        }
        match check.pass(&subject) {
            Ok(()) => println!("passed  {}", check.name),
            Err(why) => {
                println!("failed  {}: {}", check.name, why.0);
                code = ExitCode::FAILURE;
            }
        }
    }
    code
}

/// The part as the suite means it: lost after two seconds, and away as long. The mind alone remembers and may halt.
fn part(name: &str, mind: bool) -> Part {
    Part {
        name: name.into(),
        joined: Joined::All,
        lost_after_ms: 2_000,
        away_after_ms: 2_000,
        shares_memory: false,
        remembers: mind,
        may_halt: mind,
        asks_to_register: false,
        reach: adam_link::Reach::Unspecified,
        unguarded: Vec::new(),
        trusted: Vec::new(),
    }
}

fn core(folder: &Path) -> io::Result<()> {
    let [room, room_urgent, mind, mind_urgent] = inherited::streams()?;
    let run = Run::open(folder, |_| Ok(Vec::new())).map_err(io::Error::other)?;
    let remote = run.remote();
    // What a spec does: these are the parts of the body, also before one of them registers.
    remote.call(false, |core| core.keep_parts(&["room", "mind"].into()));
    for (name, is_mind, given) in [
        ("room", false, [room, room_urgent]),
        ("mind", true, [mind, mind_urgent]),
    ] {
        let (_, made) = remote.sockets(part(name, is_mind))?;
        for (suite, core) in given.into_iter().zip([made.sure, made.urgent]) {
            copy(suite.try_clone()?, core.try_clone()?);
            copy(core, suite);
        }
    }
    run.run(|_| {}).map_err(io::Error::other)
}

/// Copies on a thread of its own, and holds little: a side that does not read holds up the other.
fn copy(mut from: UnixStream, mut to: UnixStream) {
    thread::spawn(move || {
        let mut bytes = [0; 4096];
        while let Ok(count @ 1..) = from.read(&mut bytes) {
            if to.write_all(&bytes[..count]).is_err() {
                break;
            }
        }
        // Either side that ends ends the way.
        let _ = to.shutdown(std::net::Shutdown::Write);
    });
}
