//! What the part answers when the core asks what became of an action, and what it does with a stop
//! that came while the launcher was away. The core and the launcher are played by the test.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[path = "shared/desk.rs"]
mod desk;

use std::fs;
use std::time::Duration;

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::launcher::v1beta2 as wire;
use adam_link::word::Word as W;
use adam_link::{self as link, report};
use adam_sdk::kinds::messages::files;
use prost::Message as _;
use sha2::{Digest as _, Sha256};
use tokio::time::{sleep, timeout};

use desk::*;

#[tokio::test]
async fn a_command_that_has_not_begun_is_said_to_go_on_when_the_core_asks() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), true)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    while locked(&launcher.boxes).states.is_empty() {
        sleep(Duration::from_millis(5)).await;
    }
    core.ask(COMMAND).await?;
    let said = core.report().await?;
    assert!(matches!(said, report::What::Running(_)), "{said:?}");

    // It was said to run, so its end is an end, also when the box never starts.
    let not = wire::BoxNotStarted {
        cause: wire::NotStartedCause::Expired.into(),
        reason: String::new(),
    };
    launcher
        .change(wire::box_state::State::NotStarted(not))
        .await?;
    let said = core.report().await?;
    let report::What::Ended(ended) = &said else {
        return Err(format!("{said:?}").into());
    };
    assert_eq!(ended.outcome(), link::Outcome::Stopped);
    Ok(())
}

#[tokio::test]
async fn a_running_command_is_said_to_run_again_and_gives_its_output_again() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    assert_eq!(core.piece().await?.data, b"hi");
    core.ask(COMMAND).await?;
    let (mut runs, mut given) = (false, false);
    timeout(SOON, async {
        while !(runs && given) {
            match core.hear().await? {
                W::Report(report) => runs |= matches!(report.what, Some(report::What::Running(_))),
                W::Piece(piece) => given |= piece.position == 0 && piece.data == b"hi",
                _ => {}
            }
        }
        Ok::<_, Failed>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn a_write_that_waits_for_its_content_goes_on_after_the_core_asked() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    let content = b"made by a brain".to_vec();
    let write = files::Write {
        path: "made.txt".to_owned(),
        from: Some(files::write::From::Absent(true)),
        to: Sha256::digest(&content).to_vec(),
    };
    core.act(FILES, files::action::WRITE, write.encode_to_vec())
        .await?;
    let piece = |position: usize, data: &[u8], last| {
        W::Piece(link::Piece {
            key: Some(key()),
            retry: 1,
            position: position as u64,
            data: data.to_vec(),
            last,
            ..link::Piece::default()
        })
    };
    core.say(piece(0, &content[..4], false)).await?;
    core.ask(FILES).await?;
    let said = core.report().await?;
    assert!(matches!(said, report::What::Running(_)), "{said:?}");
    // The core sends again what it has not heard of as applied.
    core.say(piece(0, &content[..4], false)).await?;
    core.say(piece(4, &content[4..], true)).await?;
    let said = core.report().await?;
    let report::What::Ended(ended) = &said else {
        return Err(format!("{said:?}").into());
    };
    assert_eq!(ended.outcome(), link::Outcome::Done, "{ended:?}");
    assert_eq!(fs::read(dir.path().join("folder/made.txt"))?, content);
    Ok(())
}

#[tokio::test]
async fn a_stop_that_came_while_the_launcher_was_away_reaches_it() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    core.piece().await?;
    launcher.go().await?;
    // Long enough that the part has seen the loss.
    sleep(Duration::from_millis(200)).await;
    core.say(W::Stop(link::Stop {
        epoch: 1,
        what: Some(link::stop::What::One(link::StopOne {
            key: Some(key()),
            retry: 1,
        })),
    }))
    .await?;
    sleep(Duration::from_millis(200)).await;
    assert!(locked(&launcher.boxes).signals.is_empty());
    launcher.come()?;
    timeout(SOON, async {
        while locked(&launcher.boxes).signals.is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(locked(&launcher.boxes).signals, [libc::SIGTERM]);
    Ok(())
}

/// Lets the part die with its link and its connection to the launcher, and waits for another.
async fn again(launcher: &mut Launcher, core: Core) -> Result<Core, Failed> {
    timeout(SOON, async {
        while locked(&launcher.boxes).mark == 0 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    drop(core);
    launcher.go().await?;
    launcher.come()?;
    Core::meet(&launcher.socket).await
}

#[tokio::test]
async fn a_command_goes_on_when_only_the_part_starts_again() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    assert_eq!(core.offered, 0);
    core.start().await?;
    core.piece().await?;
    let mut core = again(&mut launcher, core).await?;
    assert_eq!(core.offered, 42);
    core.ask(COMMAND).await?;
    assert_eq!(core.piece().await?.data, b"hi");
    assert!(locked(&launcher.boxes).signals.is_empty());

    let ended = core_wire::ProcessEnd {
        how: Some(core_wire::process_end::How::ExitStatus(0)),
    };
    launcher
        .change(wire::box_state::State::Ended(ended))
        .await?;
    loop {
        match core.report().await? {
            report::What::Running(_) => {}
            report::What::Ended(ended) => {
                assert_eq!(ended.outcome(), link::Outcome::Done, "{ended:?}");
                return Ok(());
            }
            other => return Err(format!("{other:?}").into()),
        }
    }
}

#[tokio::test]
async fn a_write_asked_about_after_the_part_started_again_cannot_be_told() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let core = Core::meet(&launcher.socket).await?;
    let mut core = again(&mut launcher, core).await?;
    core.ask(FILES).await?;
    let said = core.report().await?;
    let report::What::Ended(ended) = &said else {
        return Err(format!("{said:?}").into());
    };
    assert_eq!(ended.outcome(), link::Outcome::Unspecified);
    Ok(())
}
