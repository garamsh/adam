//! The rows of docs/architecture/failure.md, "What has to pass", on a real body on one PC: with
//! the PC sandbox, and with a MICA connection to a computer behind a link that can be cut. Each test is one row; what it does is in `adam_stability::rows`.
//!
//! `cargo test` ignores them, since they need programs that are built with stop points; `run.sh`
//! builds those and runs them. One that lacks something fails and names it.

use std::path::Path;
use std::time::Duration;

use adam_stability::body::Body;
use adam_stability::needs::Missing;
use adam_stability::rows::{self, Row};
use adam_stability::subject::Target;
use adam_stability::{Error, stage, times};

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

/// After how long away the body calls the open command of a computer uncertain. The full form keeps
/// the time a body has when its spec gives none.
fn away() -> Duration {
    times(Duration::from_secs(20), Duration::from_secs(15 * 60))
}

fn start_linked(away: Duration) -> Result<Body, Error> {
    let (programs, model) = stage()?;
    Body::start_on_a_linked_computer(&programs, model, away)
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_network_is_cut() -> Row {
    // No cut of this row is as long as the time a body has when its spec gives none.
    rows::the_network_is_cut(&mut start_linked(Duration::from_secs(15 * 60))?).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_long_cut() -> Row {
    rows::a_long_cut(&mut start_linked(away())?, away()).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_halt_over_a_cut_link() -> Row {
    rows::a_halt_over_a_cut_link(&mut start_linked(away())?, away()).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_mica_connection_dies_and_hangs() -> Row {
    let start = || start_linked(Duration::from_secs(15 * 60));
    rows::a_connection_dies_and_hangs(start, Target::Computer).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_tool_server_connection_dies_and_hangs() -> Row {
    let start = || {
        let (programs, model) = stage()?;
        Body::start_with_a_tool_server(&programs, model)
    };
    rows::a_connection_dies_and_hangs(start, Target::ToolServer).await
}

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
