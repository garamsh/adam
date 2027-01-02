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
use adam_stability::subject::{Armed, Setup, Target};
use adam_stability::{Error, stage, times};
use tokio::time::timeout;

fn started(setup: Setup) -> Result<Body, Error> {
    let (programs, model) = stage()?;
    Body::start(&programs, model, setup, None)
}

fn start() -> Result<Body, Error> {
    started(Setup::Plain)
}

macro_rules! on_one_body {
    ($($row:ident),+) => {$(
        #[tokio::test]
        #[ignore = "needs the programs of a body; run.sh runs it"]
        async fn $row() -> Row {
            let mut body = start()?;
            let row = in_time(rows::$row(&mut body)).await;
            rows::explained(&mut body, row).await
        }
    )+};
}

on_one_body!(
    a_cancel_before_the_start,
    a_slow_start,
    a_plugin_hangs,
    the_core_hangs,
    halt,
    the_models_api_fails
);

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_long_run() -> Row {
    let mut body = started(Setup::ShortKeep)?;
    let row = in_time(rows::a_long_run(&mut body)).await;
    rows::explained(&mut body, row).await
}

/// Fails a row that takes far longer than it can, so that the run goes on and says what it saw.
async fn in_time(row: impl Future<Output = Row>) -> Row {
    // A row of the full form fits one job of CI, which has 6 h.
    let limit = times(Duration::from_secs(600), Duration::from_secs(6 * 3600));
    match timeout(limit, row).await {
        Ok(row) => row,
        Err(_) => Err(format!("the row did not end within {limit:?}").into()),
    }
}

/// After how long away the body calls the open command of a computer uncertain. The full form keeps
/// the time a body has when its spec gives none.
fn away() -> Duration {
    times(Duration::from_secs(20), Duration::from_secs(15 * 60))
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_network_is_cut() -> Row {
    // No cut of this row is as long as the time a body has when its spec gives none.
    let mut body = started(Setup::Linked(Duration::from_secs(15 * 60)))?;
    let row = in_time(rows::the_network_is_cut(&mut body)).await;
    rows::explained(&mut body, row).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_long_cut() -> Row {
    let mut body = started(Setup::Linked(away()))?;
    let row = in_time(rows::a_long_cut(&mut body, away())).await;
    rows::explained(&mut body, row).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_halt_over_a_cut_link() -> Row {
    let mut body = started(Setup::Linked(away()))?;
    let row = in_time(rows::a_halt_over_a_cut_link(&mut body, away())).await;
    rows::explained(&mut body, row).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_mica_connection_dies_and_hangs() -> Row {
    let start = || started(Setup::Linked(Duration::from_secs(15 * 60)));
    in_time(rows::a_connection_dies_and_hangs(start, Target::Computer)).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_tool_server_connection_dies_and_hangs() -> Row {
    let start = || started(Setup::ToolServer);
    in_time(rows::a_connection_dies_and_hangs(start, Target::ToolServer)).await
}

/// The deaths of each target are a row of their own: together their full numbers take longer than one
/// job of CI may.
macro_rules! restart_no_loss {
    ($($row:ident: $target:ident),+) => {$(
        #[tokio::test]
        #[ignore = "needs the programs of a body; run.sh runs it"]
        async fn $row() -> Row {
            in_time(rows::restart_no_loss(start, Target::$target)).await
        }
    )+};
}

restart_no_loss!(
    restart_no_loss_of_the_brain: Brain,
    restart_no_loss_of_the_core: Core,
    restart_no_loss_of_the_launcher: Launcher,
    restart_no_loss_of_the_computer: Computer,
    restart_no_loss_of_the_whole_body: WholeBody
);

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn no_action_twice() -> Row {
    in_time(rows::no_action_twice(start)).await
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_forgetting_goes_on() -> Row {
    in_time(rows::a_forgetting_goes_on(start)).await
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
    let start = |setup, armed: Option<Armed<'_>>| {
        let (programs, model) = stage()?;
        Body::start(&programs, model, setup, armed)
    };
    in_time(rows::restart_at_each_write(start, |program| {
        program.points(root)
    }))
    .await
}

/// Fills a disk, so it runs in CI alone and not on anybody's computer.
#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_disk_is_full() -> Row {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        return Err(Missing(vec!["a CI runner: this row fills a disk".to_owned()]).into());
    }
    let mut body = started(Setup::SmallDisk)?;
    let row = in_time(rows::the_disk_is_full(&mut body)).await;
    rows::explained(&mut body, row).await
}
