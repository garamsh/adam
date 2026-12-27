//! The rows of docs/architecture/failure.md, "What has to pass", with a cut network. They need a
//! MICA computer, are built with the feature `mica` and are run by hand.

use std::time::Duration;

use adam_stability::needs::Missing;
use adam_stability::relay::Relay;
use adam_stability::{Error, stage, times};

type Test = Result<(), Error>;

const NEEDED: [&str; 3] = [
    "ADAM_TEST_MICA_URL",
    "ADAM_TEST_MICA_COMPUTER",
    "ADAM_TEST_MICA_TOKEN_FILE",
];

/// The link to the computer, once all the rows need is there.
fn link() -> Result<Relay, Error> {
    let mut missing: Vec<String> = NEEDED
        .iter()
        .filter(|name| std::env::var_os(name).is_none())
        .map(|name| format!("the variable {name}"))
        .collect();
    if let Err(one) = stage() {
        missing.extend(one.0);
    }
    missing.push("the MICA connection: no cmd/adam-mica or crates/adam-mica (#6)".to_owned());
    Err(Missing(missing).into())
}

#[tokio::test]
async fn a_long_cut() -> Test {
    let relay = link()?;
    // A command of 30 min, and the link away for 20 of them.
    relay.cut(true);
    tokio::time::sleep(times(Duration::from_secs(60), Duration::from_secs(20 * 60))).await;
    relay.cut(false);
    // It is `uncertain`, the brain is told that it runs and later its end, and it did not start
    // a second time.
    Err(Missing(vec![
        "the steps of this row on a MICA computer (#6)".to_owned(),
    ])
    .into())
}

#[tokio::test]
async fn the_network_is_cut() -> Test {
    let relay = link()?;
    for cut in [5, 60, 600] {
        relay.cut(true);
        tokio::time::sleep(Duration::from_secs(cut)).await;
        relay.cut(false);
    }
    // Each command went on, its end and all its output arrived, none ran twice and none is
    // `uncertain`.
    Err(Missing(vec![
        "the steps of this row on a MICA computer (#6)".to_owned(),
    ])
    .into())
}
