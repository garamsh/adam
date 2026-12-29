//! The rows of docs/architecture/failure.md, "What has to pass", that run on one PC with the PC
//! sandbox, on a real body. Each test is one row; what it does is in `adam_stability::rows`.
//!
//! `cargo test` ignores them, since they need programs that are built with stop points; `run.sh`
//! builds those and runs them. One that lacks something fails and names it.

use std::path::Path;

use adam_stability::body::Body;
use adam_stability::needs::Missing;
use adam_stability::rows::{self, Row};
use adam_stability::{Error, stage};

fn start() -> Result<Body, Error> {
    let (programs, model) = stage()?;
    Body::start(&programs, model)
}

macro_rules! on_one_body {
    ($($row:ident),+) => {$(
        #[tokio::test]
        #[ignore = "needs the programs of a body; run.sh runs it"]
        async fn $row() -> Row {
            rows::$row(&mut start()?).await
        }
    )+};
}

on_one_body!(
    a_cancel_before_the_start,
    a_slow_start,
    a_plugin_hangs,
    the_core_hangs,
    halt,
    the_models_api_fails,
    a_long_run
);

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn restart_no_loss() -> Row {
    rows::restart_no_loss(start).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn no_action_twice() -> Row {
    rows::no_action_twice(start).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn restart_at_each_write() -> Row {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut missing = stage().err().map_or_else(Vec::new, |one| one.0);
    for program in adam_stability::stop::PROGRAMS {
        if let Err(one) = program.points(root) {
            missing.extend(one.0);
        }
    }
    if !missing.is_empty() {
        return Err(Missing(missing).into());
    }
    rows::restart_at_each_write(start, |program| program.points(root)).await
}

/// Fills a disk, so it runs in CI alone and not on anybody's computer.
#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_disk_is_full() -> Row {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        return Err(Missing(vec!["a CI runner: this row fills a disk".to_owned()]).into());
    }
    let (programs, model) = stage()?;
    rows::the_disk_is_full(&mut Body::start_on_a_small_disk(&programs, model)?).await
}
