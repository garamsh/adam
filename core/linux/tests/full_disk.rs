//! A disk that is really full: a small filesystem in memory, mounted in a user namespace of its own. Ends, halts
//! and stops still get in, and what is set aside for halts and stops is not an end's.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::event::Data;
use adam_contract::body::v1beta1::{GetStatusRequest, HaltRequest, Host, Spec};
use adam_contract::text::v1beta2::Say;
use adam_core_decide::{ActionId, Event, Opened, Record};
use adam_core_linux::body::{self, serve};
use adam_core_linux::store::{Found, Keep, Room, Store, StoreError};
use adam_core_linux::way::Run;
use adam_link::{Act, Ended, Message as _, Outcome};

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
fn halted() -> Record {
    Record::Halted {
        number: 1,
        by: "host".to_owned(),
        reason: String::new(),
    }
}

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
    store.write(&halted()).unwrap();
    assert!(is_full(store.write(&opened(MOST_ACTIONS))));

    // Everything that was taken is there after a start on the full disk, and the refused one is not.
    drop(store);
    fill(&folder.join("after"));
    let (mut store, read) = Store::open(&body, room()).unwrap();
    assert_eq!(read[..2], [halted(), Record::Resumed(0)]);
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
    store.write(&halted()).unwrap();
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
    assert!(!store.write_with(&halted(), &events).unwrap());
    assert!(store.is_full());
    let before = store.last_event().unwrap();

    // With room again what is set aside is taken again, and events that come late leave no gap.
    std::fs::remove_file(folder.join("filler")).unwrap();
    store.reclaim().unwrap();
    assert!(!store.is_full());
    store.happened(&events[..1]).unwrap();
    let Found::Kept(kept) = store.events(before, 16).unwrap() else {
        panic!("a gap where nothing is lost");
    };
    assert_eq!(kept.len(), 1);

    // Where they are lost with the program that held them, a reader is told so.
    let before = store.last_event().unwrap();
    fill(&folder.join("filler"));
    assert!(!store.write_with(&Record::Settled(id(3)), &events).unwrap());
    drop(store);
    std::fs::remove_file(folder.join("filler")).unwrap();
    let (mut store, _) = Store::open(&folder.join("body"), room()).unwrap();
    store.happened(&events[..1]).unwrap();
    assert!(matches!(
        store.events(before, 16).unwrap(),
        Found::Expired { .. }
    ));

    // An event that gets in while others wait does not hide that those are lost after it.
    fill(&folder.join("filler"));
    assert!(!store.write_with(&Record::Settled(id(4)), &events).unwrap());
    let again = Record::Halted {
        number: 2,
        by: "host".to_owned(),
        reason: String::new(),
    };
    store.write(&again).unwrap();
    let before = store.last_event().unwrap();
    assert!(!store.write_with(&Record::Settled(id(5)), &events).unwrap());
    drop(store);
    std::fs::remove_file(folder.join("filler")).unwrap();
    let (mut store, _) = Store::open(&folder.join("body"), room()).unwrap();
    store.happened(&events[..1]).unwrap();
    assert!(matches!(
        store.events(before, 16).unwrap(),
        Found::Expired { .. }
    ));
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
#[ignore = "run by a_text_that_is_said_is_not_left_out_of_the_disk"]
fn no_room_for_what_is_said() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let folder = Path::new(&folder);
    let body = folder.join("body");
    let (mut store, _) = Store::open(&body, room()).unwrap();
    let from_desk = Spec {
        host: Some(Host {
            from: "desk".into(),
            ..Host::default()
        }),
        ..Spec::default()
    };
    store
        .set_spec(1, &from_desk.encode_to_vec(), Keep::default())
        .unwrap();
    let Record::Opened(mut says) = opened(1) else {
        panic!("not opened");
    };
    says.unit = "desk".into();
    let says = Record::Opened(says);
    let text = Say {
        text: "x".repeat(900_000),
        ..Say::default()
    };
    let sent = Event::Sent {
        by: "mind".into(),
        unit: "desk".into(),
        device: "voice".into(),
        r#type: "say".into(),
        act: Act {
            key: Some(id(1).into()),
            arguments: text.encode_to_vec(),
            ..Act::default()
        },
    };
    // Room for a record of its own, and not for the text.
    std::fs::write(folder.join("slack"), vec![1; 300_000]).unwrap();
    fill(&folder.join("filler"));
    std::fs::remove_file(folder.join("slack")).unwrap();

    assert!(is_full(
        store
            .write_with(&says, std::slice::from_ref(&sent))
            .map(|_| ())
    ));
    drop(store);
    std::fs::remove_file(folder.join("filler")).unwrap();
    let (mut store, read) = Store::open(&body, room()).unwrap();
    assert!(!read.contains(&says), "the action went without its text");
    assert!(store.write_with(&says, &[sent]).unwrap());

    // It is done, and there is no room for what was said as a whole.
    let done = Event::Ended {
        by: "mind".into(),
        id: id(1),
        ended: Ended {
            outcome: Outcome::Done.into(),
            ..Ended::default()
        },
    };
    std::fs::write(folder.join("slack"), vec![1; 300_000]).unwrap();
    fill(&folder.join("filler"));
    std::fs::remove_file(folder.join("slack")).unwrap();
    let let_go = Record::Settled(id(1));
    assert!(is_full(
        store
            .write_with(&let_go, std::slice::from_ref(&done))
            .map(|_| ())
    ));
    drop(store);
    std::fs::remove_file(folder.join("filler")).unwrap();
    let (mut store, read) = Store::open(&body, room()).unwrap();
    assert!(read.contains(&says), "let go before it was said");
    assert!(store.write_with(&let_go, &[done]).unwrap());
    let Found::Kept(events) = store.events(0, 100).unwrap() else {
        panic!("the events are gone");
    };
    let is_said = |data: &Option<Data>| matches!(data, Some(Data::Said(_)));
    assert!(events.iter().any(|event| is_said(&event.data)));
}

#[test]
fn a_text_that_is_said_is_not_left_out_of_the_disk() {
    on_a_filesystem_of("32m", "no_room_for_what_is_said");
}

#[test]
fn what_must_not_be_lost_gets_into_a_full_disk() {
    on_a_filesystem_of("32m", "on_a_small_filesystem");
    on_a_filesystem_of("32m", "ends_do_not_take_the_room_of_stops");
    on_a_filesystem_of("32m", "events_that_wait_keep_no_record_out");
}

#[tokio::test]
#[ignore = "run by a_host_reads_that_the_disk_is_full_and_that_it_has_room_again"]
async fn full_as_a_host_reads_it() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let folder = Path::new(&folder);
    let body = folder.join("body");
    std::fs::create_dir(&body).unwrap();
    let run = Run::open(&body, body::kinds).unwrap();
    let (remote, id) = (run.remote(), run.id());
    let run = std::thread::spawn(move || run.run(|_| {}).unwrap());
    let socket = body.join("body.sock");
    let (at, to) = (socket.clone(), remote.clone());
    let server = tokio::spawn(async move { serve(&at, to, id).await.unwrap() });
    let address = format!("unix:{}", socket.display());
    let mut client = loop {
        if let Ok(client) = BodyServiceClient::connect(address.clone()).await {
            break client;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let mut is_full = async |halt: bool| {
        if halt {
            client.halt(HaltRequest::default()).await.unwrap();
        }
        let response = client.get_status(GetStatusRequest {}).await.unwrap();
        response.into_inner().status.unwrap().disk_full
    };
    assert!(!is_full(false).await);

    // A halt is taken on a full disk, and one of them comes to need the room that is set aside.
    fill(&folder.join("filler"));
    let mut halts = 0;
    while !is_full(true).await {
        halts += 1;
        assert!(halts < 2_000, "the disk never counted as full");
    }

    std::fs::remove_file(folder.join("filler")).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while is_full(false).await {
        assert!(Instant::now() < until, "still full with room");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    server.abort();
    let _ = server.await;
    remote.end();
    run.join().unwrap();
}

#[test]
fn a_host_reads_that_the_disk_is_full_and_that_it_has_room_again() {
    on_a_filesystem_of("32m", "full_as_a_host_reads_it");
}
