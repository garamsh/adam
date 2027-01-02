//! What the part does with starts and stops, and with a launcher that is slow, silent or another
//! one. The core and the launcher are played by the test.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[path = "shared/desk.rs"]
mod desk;

use std::fs::File;
use std::path::Path;
use std::time::Duration;

use adam_contract::launcher::v1beta2 as wire;
use adam_link::word::Word as W;
use adam_link::{self as link, report};
use adam_sdk::kinds::messages::files;
use prost::Message as _;
use sha2::{Digest as _, Sha256};
use tokio::time::{sleep, timeout};

use desk::*;

/// Long enough that the part has done what it does on its own.
const A_WHILE: Duration = Duration::from_millis(200);
/// A file of this size takes seconds to make the digest of, and no room on the disk.
const BIG: u64 = 1 << 30;

async fn until(launcher: &Launcher, done: impl Fn(&Boxes) -> bool) -> Result<(), Failed> {
    timeout(SOON, async {
        while !done(&locked(&launcher.boxes)) {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    Ok(())
}

async fn ended(core: &mut Core) -> Result<link::Ended, Failed> {
    loop {
        if let report::What::Ended(ended) = core.report().await? {
            return Ok(ended);
        }
    }
}

#[tokio::test]
async fn a_unit_without_its_folder_is_not_registered() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    launcher.go().await?;
    launcher.unit.folders.clear();
    launcher.come()?;
    assert!(Core::meet(&launcher.socket).await.is_err());
    Ok(())
}

#[tokio::test]
async fn another_unit_ends_the_part() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    launcher.go().await?;
    launcher.unit.folders.push(wire::UnitFolder {
        target: "/more".to_owned(),
        writable: false,
    });
    launcher.come()?;
    timeout(SOON, async { while core.hear().await.is_ok() {} }).await?;
    Ok(())
}

#[tokio::test]
async fn commands_are_opened_in_the_order_they_came() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    // All of them wait for the launcher, which wakes them in no order.
    launcher.go().await?;
    sleep(A_WHILE).await;
    let scripts: Vec<String> = (1..=30).map(|number| format!("echo {number}")).collect();
    for (number, script) in (1..).zip(&scripts) {
        core.start_as(number, script).await?;
    }
    sleep(A_WHILE).await;
    launcher.come()?;
    until(&launcher, |boxes| boxes.opened.len() == scripts.len()).await?;
    assert_eq!(locked(&launcher.boxes).opened, scripts);
    Ok(())
}

#[tokio::test]
async fn a_lost_answer_of_the_launcher_starts_no_second_command() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    locked(&launcher.boxes).drops = true;
    core.start().await?;
    let said = core.report().await?;
    assert!(matches!(said, report::What::Running(_)), "{said:?}");
    assert_eq!(core.piece().await?.data, b"hi");
    assert_eq!(locked(&launcher.boxes).opened.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_stop_before_the_launcher_is_asked_keeps_the_command_from_starting() -> Result<(), Failed>
{
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    launcher.go().await?;
    sleep(A_WHILE).await;
    core.start().await?;
    core.cancel(1).await?;
    sleep(A_WHILE).await;
    launcher.come()?;
    assert_eq!(ended(&mut core).await?.outcome(), link::Outcome::Stopped);
    assert!(locked(&launcher.boxes).opened.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_stop_reaches_a_box_that_waits() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), true)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    until(&launcher, |boxes| boxes.opened.len() == 1).await?;
    core.cancel(1).await?;
    until(&launcher, |boxes| boxes.signals == [libc::SIGTERM]).await
}

#[tokio::test]
async fn a_halt_reaches_a_command_that_this_process_does_not_know() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    locked(&launcher.boxes).states.push(wire::BoxState {
        name: Some(wire::BoxName {
            repeat_key: "b-1".to_owned(),
            sending: 1,
        }),
        state: Some(wire::box_state::State::Running(Default::default())),
        ..wire::BoxState::default()
    });
    core.halt().await?;
    core.stopped().await?;
    assert_eq!(locked(&launcher.boxes).signals, [libc::SIGTERM]);
    Ok(())
}

#[tokio::test]
async fn a_halt_and_a_release_are_answered_while_the_launcher_is_silent() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), true)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    until(&launcher, |boxes| boxes.opened.len() == 1).await?;
    locked(&launcher.boxes).silent = true;
    core.stop(link::stop::What::Release(link::StopRelease {
        devices: vec![COMMAND, FILES],
        ..Default::default()
    }))
    .await?;
    core.stopped().await?;
    core.halt().await?;
    assert_eq!(core.stopped().await?, [1]);
    Ok(())
}

#[tokio::test]
async fn a_halt_names_a_forgotten_conversation_until_it_is_erased() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    core.piece().await?;
    locked(&launcher.boxes).silent = true;
    core.erase().await?;
    until(&launcher, |boxes| boxes.erases == 1).await?;
    core.halt().await?;
    assert_eq!(core.stopped().await?, [1]);

    // The core says it again when the unit is back.
    launcher.go().await?;
    locked(&launcher.boxes).silent = false;
    launcher.come()?;
    sleep(A_WHILE).await;
    core.erase().await?;
    timeout(SOON, async {
        while !matches!(core.hear().await?, W::Erased(_)) {}
        Ok::<_, Failed>(())
    })
    .await??;
    core.halt().await?;
    assert_eq!(core.stopped().await?, [] as [u64; 0]);
    Ok(())
}

fn big(folder: &Path) -> Result<(), Failed> {
    Ok(File::create(folder.join("folder/big"))?.set_len(BIG)?)
}

async fn read_big(core: &mut Core, number: u64) -> Result<(), Failed> {
    let read = files::Read {
        path: "big".to_owned(),
        max_bytes: 1,
        ..Default::default()
    };
    core.act_as(number, FILES, files::action::READ, read.encode_to_vec())
        .await
}

/// Writes a new file, which fails where one is.
async fn write(core: &mut Core, number: u64, path: &str) -> Result<(), Failed> {
    let write = files::Write {
        path: path.to_owned(),
        from: Some(files::write::From::Absent(true)),
        to: Sha256::digest(b"x").to_vec(),
    };
    core.act_as(number, FILES, files::action::WRITE, write.encode_to_vec())
        .await?;
    core.say(W::Piece(link::Piece {
        key: Some(numbered(number)),
        retry: 1,
        data: b"x".to_vec(),
        last: true,
        ..link::Piece::default()
    }))
    .await
}

#[tokio::test]
async fn a_long_action_on_files_holds_up_neither_a_halt_nor_a_command() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    big(dir.path())?;
    read_big(&mut core, 1).await?;
    write(&mut core, 2, "big").await?;
    write(&mut core, 3, "cancelled").await?;
    write(&mut core, 4, "halted").await?;
    core.start_as(5, "true").await?;
    assert_eq!(core.piece().await?.data, b"hi");
    core.cancel(3).await?;
    core.halt().await?;
    // The two that have begun and have not ended, and the command, which the launcher did not end.
    assert_eq!(core.stopped().await?, [1, 2, 5]);
    let mut outcomes = std::collections::BTreeMap::new();
    timeout(SOON, async {
        while outcomes.len() < 4 {
            if let W::Report(report) = core.hear().await?
                && let Some(report::What::Ended(ended)) = report.what
            {
                let number = report.key.map_or(0, |key| key.number);
                outcomes.insert(number, ended.outcome());
            }
        }
        Ok::<_, Failed>(())
    })
    .await??;
    use link::Outcome::{Done, Failed as Refused, Stopped};
    let expected = [(1, Done), (2, Refused), (3, Stopped), (4, Stopped)];
    assert_eq!(outcomes, expected.into());
    for never in ["folder/cancelled", "folder/halted"] {
        assert!(!dir.path().join(never).exists(), "{never}");
    }
    Ok(())
}

#[tokio::test]
async fn a_forgotten_conversation_is_erased_once_its_files_are_done() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    big(dir.path())?;
    write(&mut core, 1, "big").await?;
    write(&mut core, 2, "made").await?;
    sleep(A_WHILE).await;
    core.erase().await?;
    let (mut ended, mut erased) = (false, false);
    timeout(SOON, async {
        while !(ended && erased) {
            // Where the end does not come at once after it, the erasing did not wait for the work.
            let word = match erased {
                true => timeout(A_WHILE, core.hear()).await??,
                false => core.hear().await?,
            };
            match word {
                W::Erased(_) => erased = true,
                W::Report(report) => ended |= matches!(report.what, Some(report::What::Ended(_))),
                _ => {}
            }
        }
        Ok::<_, Failed>(())
    })
    .await??;
    assert!(!dir.path().join("folder/made").exists());
    Ok(())
}
