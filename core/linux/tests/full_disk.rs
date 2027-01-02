//! A disk that is really full: a small filesystem in memory, mounted in a user namespace of its own. Ends, halts
//! and stops still get in, and what is set aside for halts and stops is not an end's.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use adam_core_decide::{ActionId, Event, Opened, Record};
use adam_core_linux::store::{Room, Store, StoreError};
use adam_link::Act;

const FOLDER: &str = "ADAM_CORE_LINUX_TEST_FULL_DISK";
const MOST_ACTIONS: u64 = 4_000;

fn room() -> Room {
    Room {
        ends: 1 << 20,
        stops: 1 << 20,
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

fn id(number: u64) -> ActionId {
    ActionId { origin: 7, number }
}

/// A record that takes a page of its own, so that the disk fills soon.
fn opened(number: u64) -> Record {
    Record::Opened(Opened {
        id: id(number),
        unit: "arm".repeat(1_000),
        device: "left".into(),
        retry: 0,
        digest: [9; 32],
        ends_with_device: false,
        under: None,
        takes_pieces: false,
        by: "mind".into(),
        keeps: false,
    })
}

fn is_full(done: Result<(), StoreError>) -> bool {
    matches!(done, Err(StoreError::Full))
}

/// Not a test of its own: the run inside the small filesystem.
#[test]
#[ignore = "run by what_must_not_be_lost_gets_into_a_full_disk"]
fn on_a_small_filesystem() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let folder = Path::new(&folder);
    let body = folder.join("body");
    let (mut store, _) = Store::open(&body, room()).unwrap();

    // The disk fills while actions are opened.
    let mut taken = 20;
    for number in 0..taken {
        store.write(&opened(number)).unwrap();
    }
    let other = folder.join("other");
    std::fs::write(&other, vec![1; 8 << 20]).unwrap();
    fill(&folder.join("filler"));
    while !is_full(store.write(&opened(taken))) {
        taken += 1;
        assert!(taken < MOST_ACTIONS, "the disk never filled");
    }
    assert!(body.join("reserve").exists() && body.join("reserve-stops").exists());

    // Ends get in, in the room for ends, and then the halt in the room for stops.
    for number in 0..taken / 2 {
        store.write(&Record::Settled(id(number))).unwrap();
    }
    store.write(&Record::Stopped(id(taken - 1))).unwrap();
    store.write(&Record::Halted(1)).unwrap();
    assert!(is_full(store.write(&opened(MOST_ACTIONS))));

    // Everything that was taken is there after a start on the full disk, and the refused one is not.
    drop(store);
    fill(&folder.join("after"));
    let (mut store, read) = Store::open(&body, room()).unwrap();
    assert_eq!(read[..2], [Record::Halted(1), Record::Resumed(0)]);
    let opened_numbers: Vec<u64> = read
        .iter()
        .filter_map(|record| match record {
            Record::Opened(opened) => Some(opened.id.number),
            _ => None,
        })
        .collect();
    assert!(opened_numbers.into_iter().eq(taken / 2..taken));

    // With room again all goes on by itself.
    for file in ["other", "filler", "after"] {
        std::fs::remove_file(folder.join(file)).unwrap();
    }
    store.write(&opened(MOST_ACTIONS)).unwrap();
}

/// What is set aside for halts and stops stays for them when ends have used all that theirs left.
#[test]
#[ignore = "run by what_must_not_be_lost_gets_into_a_full_disk"]
fn ends_do_not_take_the_room_of_stops() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let folder = Path::new(&folder);
    let body = folder.join("body");
    let (mut store, _) = Store::open(&body, room()).unwrap();
    for number in 0..200 {
        store.write(&opened(number)).unwrap();
    }
    fill(&folder.join("filler"));
    // After each end the room that it has freed is filled again, so the next one has only what is set aside.
    let mut number = 0;
    while number < 200 && !is_full(store.write(&Record::Settled(id(number)))) {
        fill(&folder.join(format!("slack{number}")));
        number += 1;
    }
    assert!(body.join("reserve-stops").exists());
    store.write(&Record::Halted(1)).unwrap();
}

/// Events that wait take none of the room that is set aside: a halt and a stop get in without them.
#[test]
#[ignore = "run by what_must_not_be_lost_gets_into_a_full_disk"]
fn events_that_wait_keep_no_record_out() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let folder = Path::new(&folder);
    let (mut store, _) = Store::open(&folder.join("body"), room()).unwrap();
    for number in 0..20 {
        store.write(&opened(number)).unwrap();
    }
    fill(&folder.join("filler"));
    let events: Vec<Event> = (0..200)
        .map(|number| Event::Sent {
            by: "mind".into(),
            unit: "arm".into(),
            device: "left".into(),
            r#type: "bend".into(),
            act: Act {
                key: Some(id(number).into()),
                arguments: vec![7; 60_000],
                ..Act::default()
            },
        })
        .collect();
    assert!(!store.write_with(&Record::Settled(id(1)), &events).unwrap());
    assert!(!store.write_with(&Record::Stopped(id(2)), &events).unwrap());
    assert!(!store.write_with(&Record::Halted(1), &events).unwrap());
}

fn on_a_filesystem_of(size: &str, test: &str) {
    let folder = tempfile::tempdir().unwrap();
    let mount = format!(
        "mount -t tmpfs -o size={size} tmpfs \"$1\" && exec \"$2\" --exact {test} --ignored --nocapture"
    );
    let status = Command::new("unshare")
        .args(["-Urm", "sh", "-c", &mount, "sh"])
        .arg(folder.path())
        .arg(std::env::current_exe().unwrap())
        .env(FOLDER, folder.path())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

#[test]
fn what_must_not_be_lost_gets_into_a_full_disk() {
    on_a_filesystem_of("32m", "on_a_small_filesystem");
    on_a_filesystem_of("32m", "ends_do_not_take_the_room_of_stops");
    on_a_filesystem_of("32m", "events_that_wait_keep_no_record_out");
}
