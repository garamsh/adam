//! What a record tells of a box, without a box.

use std::path::Path;
use std::time::Duration;

use adam_box::{Cause, End, Record, RecordError, State, Status};
use nix::sys::signal::Signal;

fn state(status: Status) -> State {
    State {
        status,
        why: String::new(),
    }
}

fn lost() -> State {
    state(Status::Ended {
        end: End::Lost,
        dropped: 0,
    })
}

fn made(folder: &Path) -> Result<Record, RecordError> {
    Record::make(folder.join("a.1"))
}

#[test]
fn the_first_word_on_a_record_stays() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let record = made(folder.path())?;
    assert_eq!(record.state()?, state(Status::Waiting));

    let want = state(Status::NotStarted {
        cause: Cause::Cancelled,
        reason: "a stop came first".to_owned(),
    });
    assert_eq!(record.settle(Cause::Cancelled, "a stop came first")?, want);
    assert_eq!(record.settle(Cause::Asked, "asked")?, want);
    assert!(matches!(
        Record::make(record.path()),
        Err(RecordError::Exists)
    ));
    Ok(())
}

#[test]
fn a_record_that_a_crash_cut_short_is_made_whole() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("a.1");
    std::fs::create_dir(&path)?;
    std::fs::write(path.join("mark-supervisor"), "")?;
    Record::at(&path).repair()?;
    let settled = Record::at(&path).settle(Cause::Asked, "asked")?;
    assert!(matches!(settled.status, Status::NotStarted { .. }));
    Ok(())
}

#[test]
fn of_a_broken_record_nobody_can_tell_what_became() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let record = made(folder.path())?;
    for name in ["end", "start", "why"] {
        std::fs::write(record.path().join(name), "not what was written")?;
        assert_eq!(record.state()?, lost(), "{name}");
        std::fs::remove_file(record.path().join(name))?;
    }
    Ok(())
}

#[test]
fn a_mark_without_a_supervisor_is_an_end_that_nobody_saw() -> Result<(), Box<dyn std::error::Error>>
{
    let folder = tempfile::tempdir()?;
    let record = made(folder.path())?;
    std::fs::write(record.path().join("start"), "\"Start\"")?;
    assert_eq!(record.state()?, lost());
    assert_eq!(record.supervisor()?, None);
    record.kill()?;
    Ok(())
}

#[test]
fn a_signal_of_a_box_without_a_reader_keeps_only_its_reason()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let record = made(folder.path())?;
    record.signal(Signal::SIGTERM as i32, Duration::ZERO, "cancel")?;
    assert_eq!(record.state()?.why, "cancel");
    assert!(matches!(
        record.signal(Signal::SIGTERM as i32, Duration::ZERO, &"x".repeat(101)),
        Err(RecordError::LongReason(101))
    ));
    Ok(())
}

#[test]
fn following_a_box_of_which_nothing_is_left_returns() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let record = made(folder.path())?;
    let mut changes = 0;
    record.follow(|| changes += 1)?;
    assert_eq!(changes, 0);
    Ok(())
}
