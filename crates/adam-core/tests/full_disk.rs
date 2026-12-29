//! A disk that is really full: a small filesystem in memory, mounted in a user namespace of its own.
//! Halts, cancels and ends still get in, and what is set aside for halts and cancels is not an end's.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use adam_contract::body::v1alpha1::{SpecChanged, event};
use adam_contract::core::v1alpha1::{End, Identity, Outcome};
use adam_contract::plugin::v1alpha1::{HostCancel, HostSaid};
use adam_core::journal::actions::Request;
use adam_core::journal::brains::Taken;
use adam_core::journal::{Journal, JournalError, Options};
use adam_core::key::RepeatKey;
use adam_core::stop::{Side, Stops, Write};
use bytes::Bytes;

const FOLDER: &str = "ADAM_CORE_TEST_FULL_DISK";
const UNIT: &str = "desk";

/// The room that was given up and taken, as the stop points see it.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<(Write, Side)>>>);

impl Stops for Seen {
    fn at(&self, write: Write, side: Side) {
        self.0.lock().unwrap().push((write, side));
    }
}

/// Takes all the room that is left.
fn fill(path: &Path) {
    let mut file = File::create(path).unwrap();
    let mut size = 1 << 20;
    while size > 0 {
        if file.write_all(&vec![1; size]).is_err() {
            size /= 2;
        }
    }
}

fn key(journal: &mut Journal, number: usize) -> RepeatKey {
    let prefix = journal.brain_start("llm").unwrap().key_prefix;
    RepeatKey::parse(&format!("{prefix}{number}")).unwrap()
}

fn is_full<T: std::fmt::Debug>(result: Result<T, JournalError>) -> bool {
    matches!(result, Err(JournalError::DiskFull))
}

/// Not a test of its own: the run inside the small filesystem.
#[test]
#[ignore = "run by halts_cancels_and_ends_get_into_a_full_disk"]
fn on_a_small_filesystem() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let folder = Path::new(&folder);
    let body = folder.join("body");
    let seen = Seen::default();
    let options = Options {
        stops: Some(Box::new(seen.clone())),
        ..Options::default()
    };
    let mut journal = Journal::open(&body, options).unwrap();
    let identity = Identity::default();
    let keys: Vec<_> = (0..60).map(|n| key(&mut journal, n)).collect();
    let requests: Vec<_> = keys
        .iter()
        .map(|key| Request {
            brain: "llm",
            key,
            unit: UNIT,
            identity: &identity,
            device: "desk.command",
            action_type: "start",
            content: b"make",
            end_can_be_looked_up: true,
            intent: true,
        })
        .collect();
    journal.intend(&requests).unwrap();
    happened(&mut journal).unwrap();
    // What is freed at the end has to hold both reserves and the ends again.
    let other = folder.join("other");
    std::fs::write(&other, vec![1; 64 << 20]).unwrap();
    let filler = folder.join("filler");
    fill(&filler);

    // Something new is refused while all the room set aside is still there, and the journal says so.
    assert!(!journal.disk_full());
    assert!(is_full(journal.host_said(
        "llm",
        "first",
        &[b'x'; 1 << 20],
        &HostSaid::default(),
        1
    )));
    assert!(body.join("reserve").exists() && body.join("reserve-stops").exists());
    assert!(journal.disk_full());
    journal.take_room_again().unwrap();
    assert!(journal.disk_full());

    // Ends until no more fit.
    let large = End {
        outcome: Outcome::Done.into(),
        detail: Bytes::from(vec![7; 1 << 20]),
        ..End::default()
    };
    let mut taken = 0;
    while !is_full(journal.ended(UNIT, &keys[taken], 1, &large, 1)) {
        taken += 1;
        assert!(taken < 50, "the disk never filled");
    }
    assert!(taken > 0, "no end got in");
    assert!(journal.disk_full());

    // Nothing else is taken, and nothing is left of the room that could not be taken again.
    assert!(is_full(journal.host_said(
        "llm",
        "say",
        b"",
        &HostSaid::default(),
        1
    )));
    assert!(!body.join("reserve").exists());

    // A halt that fits nowhere else takes the room kept for stops, and what it leaves of that room
    // is not an end's.
    fill(&folder.join("slack"));
    assert!(body.join("reserve-stops").exists());
    journal.halt("host", &"x".repeat(1 << 19), 2).unwrap();
    assert!(!body.join("reserve-stops").exists());
    assert!(is_full(journal.ended(UNIT, &keys[taken], 1, &large, 2)));

    // Stops get in, more than once, and ends stay out of their room.
    for round in 0..3 {
        let key = &keys[59 - round];
        assert_eq!(journal.cancel("llm", key).unwrap().stops.len(), 1);
        assert!(is_full(journal.ended(UNIT, &keys[taken], 1, &large, 2)));
        journal.halt("host", "stop", 3).unwrap();
        assert!(is_full(journal.ended(UNIT, &keys[taken], 1, &large, 4)));
    }
    let cancel = HostCancel::default();
    let first = journal
        .host_cancel("llm", "first", b"", &cancel, 5)
        .unwrap();
    let Taken::New(first) = first else {
        panic!("not taken: {first:?}");
    };
    // A cancel that still waits is this one.
    assert_eq!(
        journal
            .host_cancel("llm", "second", b"", &cancel, 6)
            .unwrap(),
        Taken::Before(first.input.number)
    );
    // Events take none of the room of stops.
    for _ in 0..2000 {
        journal.halt("host", "stop", 7).unwrap();
        assert!(is_full(happened(&mut journal)));
    }
    // A core that ended in order starts on a full disk, and is halted still.
    drop(journal);
    fill(&folder.join("after"));
    let options = Options {
        stops: Some(Box::new(seen.clone())),
        ..Options::default()
    };
    let mut journal = Journal::open(&body, options).unwrap();
    assert!(journal.halt_state().unwrap().halted);
    for side in [Side::Before, Side::After] {
        let seen = seen.0.lock().unwrap();
        assert!(seen.contains(&(Write::ReserveRelease, side)), "{side:?}");
        assert!(seen.contains(&(Write::ReserveTake, side)), "{side:?}");
    }

    // With room again all goes on by itself.
    std::fs::remove_file(filler).unwrap();
    std::fs::remove_file(other).unwrap();
    std::fs::remove_file(folder.join("slack")).unwrap();
    std::fs::remove_file(folder.join("after")).unwrap();
    journal.take_room_again().unwrap();
    assert!(!journal.disk_full());
    journal.ended(UNIT, &keys[taken], 1, &large, 7).unwrap();
    assert!(matches!(
        journal.host_said("llm", "say", b"", &HostSaid::default(), 8),
        Ok(Taken::New(_))
    ));
    assert!(!journal.disk_full());
    // Whoever reads along is told that events are missing.
    let before = journal.last_event().unwrap();
    assert!(happened(&mut journal).unwrap() > before + 1);
}

fn happened(journal: &mut Journal) -> Result<u64, JournalError> {
    let data = event::Data::Spec(SpecChanged { revision: 1 });
    journal.happened("core", data)
}

#[test]
fn halts_cancels_and_ends_get_into_a_full_disk() {
    let folder = tempfile::tempdir().unwrap();
    let mount = "mount -t tmpfs -o size=128m tmpfs \"$1\" && \
                 exec \"$2\" --exact on_a_small_filesystem --ignored --nocapture";
    let status = Command::new("unshare")
        .args(["-Urm", "sh", "-c", mount, "sh"])
        .arg(folder.path())
        .arg(std::env::current_exe().unwrap())
        .env(FOLDER, folder.path())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}
