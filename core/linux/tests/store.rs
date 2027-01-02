//! The store keeps the state that the records make, through a close and through a kill of the program that writes.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};

use adam_core_decide::{
    ActionId, Core, Input, InputKey, InputWhat, Memory, Now, Opened, Record, Settings, State,
};
use adam_core_linux::store::{Found, Keep, Room, Store, StoreError};

const FOLDER: &str = "ADAM_CORE_LINUX_TEST_STORE";

fn room() -> Room {
    Room {
        ends: 1 << 16,
        stops: 1 << 16,
    }
}

fn unit(name: &str, mark: u64) -> Record {
    let kind = adam_link::Kind {
        name: "never.seen/limb/v1".into(),
        minor: 2,
        digest: u64::MAX - 1,
    };
    Record::Unit {
        unit: name.into(),
        mark,
        devices: vec![("left".into(), kind.clone()), ("a".into(), kind)],
    }
}

fn opened(number: u64, retry: u32) -> Record {
    Record::Opened(Opened {
        id: id(number),
        unit: "arm".into(),
        device: "left".into(),
        retry,
        ends_with_device: number.is_multiple_of(2),
        under: None,
        takes_pieces: false,
    })
}

/// Origins are random numbers, so the upper bit is set as often as not.
fn id(number: u64) -> ActionId {
    ActionId {
        origin: u64::MAX - number % 2,
        number,
    }
}

fn state(records: Vec<Record>) -> Vec<Record> {
    let settings = Settings {
        run: 1,
        max_word: 65_536,
        max_event: 1 << 20,
        room: 4096,
        readers: 2,
    };
    let now = Now { us: 1, unix_ns: 0 };
    Core::new(settings, Vec::new(), Box::new(|| 1), now, records).records()
}

/// Random records of every sort, each after which the store is closed and opened again. What `core/decide` makes
/// of what the store gives back is what it makes of the records themselves.
#[test]
fn what_is_read_again_makes_the_state_that_the_written_records_make() {
    for seed in 1..=5_u64 {
        let folder = tempfile::tempdir().unwrap();
        let mut bits = seed;
        let mut next = |of: u64| {
            bits = bits.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (bits >> 33) % of
        };
        let mut written = vec![unit("arm", u64::MAX)];
        let (mut store, _) = Store::open(folder.path(), room()).unwrap();
        store.write(&written[0]).unwrap();
        let mut halts = 0;
        for step in 0..60 {
            let record = match next(9) {
                0 => unit("arm", next(u64::MAX)),
                1 => unit("arm/eye", next(5)),
                2 | 3 => opened(next(9), step),
                4 => Record::Stopped(id(next(9))),
                5 => Record::Settled(id(next(9))),
                6 => {
                    halts += 1;
                    Record::Halted(halts)
                }
                7 => Record::Resumed(halts),
                _ => Record::Forgotten(["arm", "arm/eye"][usize::from(next(2) == 1)].to_owned()),
            };
            // As the core writes: a unit with an open action is not forgotten, and nothing opens on one that is.
            let on = |unit: &str, record: &Record| match record {
                Record::Opened(opened) => opened.unit == unit,
                Record::Unit { unit: of, .. } => of == unit,
                _ => false,
            };
            let record = match record {
                Record::Forgotten(name)
                    if state(written.clone())
                        .iter()
                        .any(|kept| matches!(kept, Record::Opened(_)) && on(&name, kept)) =>
                {
                    Record::Resumed(halts)
                }
                Record::Opened(_) if !state(written.clone()).iter().any(|kept| on("arm", kept)) => {
                    unit("arm", 1)
                }
                record => record,
            };
            store.write(&record).unwrap();
            written.push(record);
            drop(store);
            let (again, read) = Store::open(folder.path(), room()).unwrap();
            store = again;
            assert_eq!(
                state(read),
                state(written.clone()),
                "seed {seed} step {step}"
            );
        }
    }
}

/// The order in which actions were opened is the order in which the core takes them up again.
#[test]
fn actions_are_read_in_the_order_in_which_they_were_opened() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    for record in [
        opened(5, 0),
        opened(2, 0),
        opened(9, 0),
        opened(5, 1),
        Record::Settled(id(9)),
    ] {
        store.write(&record).unwrap();
    }
    drop(store);
    let (_, read) = Store::open(folder.path(), room()).unwrap();
    assert_eq!(read, [opened(2, 0), opened(5, 1)]);
}

#[test]
fn a_halt_that_is_given_again_does_not_take_back_a_later_one() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    store.write(&Record::Halted(2)).unwrap();
    store.write(&Record::Halted(1)).unwrap();
    drop(store);
    let (_, read) = Store::open(folder.path(), room()).unwrap();
    assert_eq!(read, [Record::Halted(2), Record::Resumed(0)]);
}

#[test]
fn a_second_core_does_not_get_the_store() {
    let folder = tempfile::tempdir().unwrap();
    let first = Store::open(folder.path(), room()).unwrap();
    assert!(matches!(
        Store::open(folder.path(), room()),
        Err(StoreError::Broken(_))
    ));
    drop(first);
    assert!(Store::open(folder.path(), room()).is_ok());
}

/// Not a test of its own: writes until it is killed, and says each write that has returned.
#[test]
#[ignore = "run by a_kill_while_it_writes_loses_nothing_that_was_written"]
fn writes_until_it_is_killed() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let (mut store, read) = Store::open(folder.as_ref(), room()).unwrap();
    for number in read.len() as u64..u64::MAX {
        store.write(&opened(number, 0)).unwrap();
        println!("written {number}");
    }
}

#[test]
fn a_kill_while_it_writes_loses_nothing_that_was_written() {
    let folder = tempfile::tempdir().unwrap();
    let mut known = 0;
    for round in 1..=10 {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "writes_until_it_is_killed",
                "--ignored",
                "--nocapture",
            ])
            .env(FOLDER, folder.path())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut heard = 0;
        while heard < round * 3 {
            let line = said.next().expect("it writes until killed").unwrap();
            // The harness writes its own words before the first of them, on the same line.
            if let Some((_, number)) = line.split_once("written ") {
                known = number.parse::<u64>().unwrap() + 1;
                heard += 1;
            }
        }
        child.kill().unwrap();
        child.wait().unwrap();
        let (_, read) = Store::open(folder.path(), room()).unwrap();
        let numbers: Vec<u64> = read
            .iter()
            .map(|record| match record {
                Record::Opened(opened) => opened.id.number,
                other => panic!("not written: {other:?}"),
            })
            .collect();
        assert!(numbers.len() as u64 >= known, "round {round}: {numbers:?}");
        assert!(numbers.iter().copied().eq(0..numbers.len() as u64));
    }
}

#[test]
fn only_the_oldest_events_are_let_go_of() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    // Room for a few events and no more.
    let keep = Keep {
        max_bytes: 100,
        max_age_ms: 0,
    };
    store.set_spec(1, b"a spec", keep).unwrap();
    for number in 1..=20 {
        store.write(&Record::Halted(number)).unwrap();
        store.write(&Record::Resumed(number)).unwrap();
    }
    assert_eq!(store.last_event().unwrap(), 41);
    let Found::Expired { after } = store.events(1, 16).unwrap() else {
        panic!("an old cursor is not told");
    };
    let Found::Kept(kept) = store.events(after, 16).unwrap() else {
        panic!("cannot go on");
    };
    let ids: Vec<u64> = kept.iter().map(|event| event.id).collect();
    assert!(ids.len() < 16);
    assert_eq!(ids, (after + 1..=41).collect::<Vec<_>>());
}

fn kept_key(key: &str, number: u64, what: &InputWhat) -> InputKey {
    InputKey {
        key: key.to_owned(),
        number,
        digest: what.digest(),
    }
}

#[test]
fn what_is_kept_of_a_part_is_read_as_it_was_written() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    let part = "llm".to_owned();
    let memory = |keys: &[(&str, u64, &InputWhat)], last_input, last_record| {
        Record::Memory(Memory {
            part: "llm".to_owned(),
            origin: 7,
            last_input,
            last_record,
            last_action: 0,
            keys: keys
                .iter()
                .map(|(key, at, what)| kept_key(key, *at, what))
                .collect(),
        })
    };
    let input = |number, key: &str, what| {
        Record::Input(Input {
            part: part.clone(),
            number,
            key: key.to_owned(),
            at_unix_ns: 5,
            source: "person".to_owned(),
            trusted: true,
            what,
        })
    };
    let state = |number, snapshot, inputs: &[u64]| {
        Record::State(State {
            part: part.clone(),
            number,
            snapshot,
            data: vec![u8::try_from(number).unwrap()].into(),
            inputs: inputs.to_vec(),
            settles: Vec::new(),
        })
    };
    let said = InputWhat::Said(b"words".to_vec().into());
    for record in [
        memory(&[], 0, 0),
        input(1, "a", said.clone()),
        input(2, "", InputWhat::Cancel),
        state(1, false, &[1]),
        state(2, false, &[]),
        state(2, true, &[]),
        state(3, false, &[]),
        // Given again after a full disk: it is in the snapshot.
        state(1, false, &[]),
        input(3, "c", said.clone()),
    ] {
        store.write(&record).unwrap();
    }
    // The action is over and its row is gone, and its number stays used.
    let id = ActionId {
        origin: 7,
        number: 9,
    };
    store
        .write(&Record::Opened(Opened {
            id,
            unit: "arm".to_owned(),
            device: "left".to_owned(),
            retry: 0,
            ends_with_device: false,
            under: None,
            takes_pieces: false,
        }))
        .unwrap();
    store.write(&Record::Settled(id)).unwrap();
    drop(store);
    let (_, read) = Store::open(folder.path(), room()).unwrap();
    assert_eq!(
        read,
        [
            Record::Memory(Memory {
                part: part.clone(),
                origin: 7,
                last_input: 3,
                last_record: 3,
                last_action: 9,
                keys: vec![kept_key("a", 1, &said), kept_key("c", 3, &said)],
            }),
            state(2, true, &[]),
            state(3, false, &[]),
            input(2, "", InputWhat::Cancel),
            input(3, "c", said),
        ]
    );
}

#[test]
fn a_number_of_an_input_that_came_before_its_memory_is_not_given_again() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    // The disk refused the memory, and what was said is written before the memory is given again.
    store
        .write(&Record::Input(Input {
            part: "llm".to_owned(),
            number: 1,
            key: "a".to_owned(),
            at_unix_ns: 5,
            source: "person".to_owned(),
            trusted: true,
            what: InputWhat::Said(b"words".to_vec().into()),
        }))
        .unwrap();
    drop(store);
    let (mut store, records) = Store::open(folder.path(), room()).unwrap();
    assert!(
        records
            .iter()
            .any(|record| matches!(record, Record::Input(input) if input.number == 1)),
        "what was said is not there without the memory of its part: {records:?}"
    );
    store
        .write(&Record::Memory(Memory {
            part: "llm".to_owned(),
            origin: 7,
            last_input: 0,
            last_record: 0,
            last_action: 0,
            keys: Vec::new(),
        }))
        .unwrap();
    drop(store);
    let (_, records) = Store::open(folder.path(), room()).unwrap();
    assert!(
        records
            .iter()
            .any(|record| matches!(record, Record::Memory(memory) if memory.last_input == 1)),
        "{records:?}"
    );
}
