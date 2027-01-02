//! The suites, one for each side of the contract, and the rules of every part, whichever side it is.

use std::path::Path;
use std::time::{Duration, Instant};

use adam_link::word::Word as W;

use crate::check::{Failure, Outcome, ensure};
use crate::play::{Core, LOST_AFTER, PATIENCE};
use crate::subject::Subject;

pub mod brain;
pub mod command;
pub mod core;
pub mod device;
pub mod files;
pub mod skills;
pub mod tools;
pub mod user;

fn hello_comes_first(subject: &Subject, folder: &Path) -> Outcome {
    let mut core = Core::start(subject, folder)?;
    let first = core
        .next(Instant::now() + PATIENCE)?
        .ok_or("nothing was said")?;
    ensure(first.bytes <= 4096, "the first word is over 4 KiB")?;
    let Some(W::Hello(hello)) = first.word else {
        return Err(Failure(format!("the first word is {:?}", first.word)));
    };
    ensure(hello.versions.contains(&1), "version 1 is not named")?;
    ensure(
        (256..=1 << 20).contains(&hello.max_word) && (50..=60_000).contains(&hello.lost_after_ms),
        format!("a limit of Hello is out of range: {hello:?}"),
    )?;
    core.part = hello;
    core.nothing(
        "before the core answered, more than Hello was said",
        Duration::from_millis(1_500),
        |word| !matches!(word, W::Hello(_)),
    )
}

fn hello_is_said_again(subject: &Subject, folder: &Path) -> Outcome {
    let mut core = Core::start(subject, folder)?;
    core.heard_hello()?;
    core.heard_hello()
}

/// After a session has begun: nothing is silent for as long as the core waits.
fn heard_of(core: &mut Core) -> Outcome {
    let mut last = Instant::now();
    let until = last + LOST_AFTER * 3;
    while Instant::now() < until {
        let heard = core.next(Instant::now() + LOST_AFTER)?;
        ensure(
            heard.is_some() && last.elapsed() <= LOST_AFTER,
            format!("nothing was heard for {LOST_AFTER:?}"),
        )?;
        last = Instant::now();
    }
    Ok(())
}
