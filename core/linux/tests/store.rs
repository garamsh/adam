//! The store keeps the state that the records make, through a close and through a kill of the program that writes.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[path = "../../decide/tests/body/package.rs"]
mod package;

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use adam_contract::body::v1beta1::event::Data;
use adam_contract::body::v1beta1::{Host, Spec};
use adam_contract::core::v1beta1::{EndReason, Outcome as ContractOutcome};
use adam_contract::text::v1beta1::Say;
use adam_core_decide::{
    ActionId, Core, End, Erasure, Event, Input, InputKey, InputWhat, Kind, Memory, Now, Opened,
    Record, Settings, State,
};
use adam_core_linux::store::{Found, Keep, Room, Store, StoreError};
use adam_core_linux::way::Run;
use adam_link::{Act, Ended, Message as _, NotStarted, Outcome, Report, Why, report};
use rusqlite::types::Value;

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
        digest: [9; 32],
        ends_with_device: number.is_multiple_of(2),
        under: None,
        takes_pieces: false,
        by: "mind".into(),
        keeps: false,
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
                    halt(halts)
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

fn halt(number: u64) -> Record {
    Record::Halted {
        number,
        by: "host".to_owned(),
        reason: format!("halt {number}"),
    }
}

#[test]
fn a_halt_that_is_given_again_does_not_take_back_a_later_one() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    store.write(&halt(2)).unwrap();
    store.write(&halt(1)).unwrap();
    drop(store);
    let (_, read) = Store::open(folder.path(), room()).unwrap();
    assert_eq!(read, [halt(2), Record::Resumed(0)]);
}

/// A store as v0.2.0-dev.1 wrote it: its own code made it, and `sqlite3 .dump` of it is this.
const DEV_1: &str = include_str!("store/dev1.sql");
/// What builds after it added without a new number of the layout.
const AFTER_DEV_1: &str = "CREATE TABLE forgotten (key TEXT PRIMARY KEY, asked TEXT NOT NULL, brain TEXT NOT NULL,
    origin INTEGER NOT NULL, last_input INTEGER NOT NULL, events_up_to INTEGER NOT NULL, wiped INTEGER NOT NULL);";
/// The tables of the layout with the number 2. A change of them is a new number, a way from each older one in
/// `Store::open`, and a file of its own.
const LAYOUT: (i64, &str) = (2, include_str!("store/layout2.sql"));

fn database(folder: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(folder.join("core.db")).unwrap()
}

/// Each row of `table`, with the named columns.
fn rows(db: &rusqlite::Connection, table: &str, columns: &[String]) -> Vec<Vec<Value>> {
    let columns = columns
        .iter()
        .map(|column| format!("\"{column}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT {columns} FROM \"{table}\" ORDER BY {columns}");
    let mut all = db.prepare(&sql).unwrap();
    let count = all.column_count();
    let all = all.query_map([], |row| (0..count).map(|at| row.get(at)).collect());
    all.unwrap().collect::<Result<_, _>>().unwrap()
}

/// Each table with its columns: name, type, whether it may be NULL, its default and its place in the key.
fn shape(db: &rusqlite::Connection) -> BTreeMap<String, Vec<(String, String)>> {
    let sql = "SELECT t.name, c.name, c.type || ' ' || c.\"notnull\" || ' ' || ifnull(c.dflt_value, '-') || ' ' || c.pk
        FROM sqlite_master t, pragma_table_info(t.name) c WHERE t.type = 'table' ORDER BY t.name, c.cid";
    let mut all = db.prepare(sql).unwrap();
    let mut shape = BTreeMap::<String, Vec<(String, String)>>::new();
    let mut found = all.query([]).unwrap();
    while let Some(row) = found.next().unwrap() {
        let column = (row.get(1).unwrap(), row.get(2).unwrap());
        shape.entry(row.get(0).unwrap()).or_default().push(column);
    }
    shape
}

#[test]
fn a_store_of_layout_1_is_opened_with_all_that_it_holds_and_nothing_that_it_deleted() {
    const DELETED: &[u8] = b"DELETED-BEFORE";
    let fresh = tempfile::tempdir().unwrap();
    drop(Store::open(fresh.path(), room()).unwrap());
    for added in ["", AFTER_DEV_1] {
        let folder = tempfile::tempdir().unwrap();
        let db = database(folder.path());
        db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA secure_delete = OFF;")
            .unwrap();
        db.execute_batch(DEV_1).unwrap();
        db.execute_batch(added).unwrap();
        // Enough that free pages are left of it.
        for number in 0..2000 {
            let text = DELETED.repeat(300);
            db.execute(
                "INSERT INTO state VALUES ('gone', ?1, 0, ?2)",
                (number, text),
            )
            .unwrap();
        }
        db.execute_batch(
            "DELETE FROM state WHERE part = 'gone' AND number % 2 = 0; DELETE FROM state WHERE part = 'gone';",
        )
        .unwrap();
        let held: Vec<_> = shape(&db)
            .into_iter()
            .map(|(table, columns)| {
                let columns: Vec<String> = columns.into_iter().map(|(name, _)| name).collect();
                let rows = rows(&db, &table, &columns);
                (table, columns, rows)
            })
            .collect();
        drop(db);
        let holds = || {
            let files = std::fs::read_dir(folder.path()).unwrap();
            files
                .map(|file| file.unwrap().path())
                .filter(|path| path.is_file())
                .any(|path| {
                    let bytes = std::fs::read(path).unwrap();
                    bytes.windows(DELETED.len()).any(|at| at == DELETED)
                })
        };
        assert!(holds(), "the old store has nothing left to be rid of");
        // What a core left that ended while it wrote the file anew.
        let half = ["core.db.new", "core.db.new-journal"].map(|name| folder.path().join(name));
        for path in &half {
            std::fs::write(path, b"half of a file").unwrap();
        }

        let (store, records) = Store::open(folder.path(), room()).unwrap();
        let Found::Kept(events) = store.events(0, 100).unwrap() else {
            panic!("its events are gone");
        };
        let types: Vec<&str> = events.iter().map(|event| event.r#type.as_str()).collect();
        assert_eq!(types, ["unit", "input", "halt"]);
        drop(store);
        assert!(!holds());
        assert!(!half.iter().any(|path| path.exists()));
        let db = database(folder.path());
        for (table, columns, before) in &held {
            assert_eq!(&rows(&db, table, columns), before, "{table}");
        }
        assert_eq!(shape(&db), shape(&database(fresh.path())));
        drop(db);
        let unsaid = Record::Halted {
            number: 1,
            by: String::new(),
            reason: String::new(),
        };
        assert_eq!(records[0], unsaid);
        let of = |is: fn(&Record) -> bool| records.iter().filter(|record| is(record)).count();
        assert_eq!(of(|record| matches!(record, Record::Unit { .. })), 1);
        assert_eq!(of(|record| matches!(record, Record::Opened(_))), 2);
        assert_eq!(of(|record| matches!(record, Record::Memory(_))), 1);
        assert_eq!(of(|record| matches!(record, Record::Input(_))), 1);
        assert_eq!(of(|record| matches!(record, Record::State(_))), 1);
        // The body starts, which reads every table that it has.
        Run::open(folder.path(), |_| Ok(Vec::new())).unwrap();
    }
}

#[test]
fn the_tables_are_those_of_the_number_of_their_layout() {
    let folder = tempfile::tempdir().unwrap();
    drop(Store::open(folder.path(), room()).unwrap());
    let db = database(folder.path());
    let number: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    let sql = "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name";
    let mut all = db.prepare(sql).unwrap();
    let all = all.query_map([], |row| row.get::<_, String>(0)).unwrap();
    // Comments and the way it is laid out are no change.
    let all: String = all
        .map(|sql| {
            let lines = sql.as_ref().unwrap().lines();
            let words: Vec<&str> = lines
                .map(|line| line.split("--").next().unwrap_or_default())
                .flat_map(str::split_whitespace)
                .collect();
            words.join(" ") + "\n"
        })
        .collect();
    assert_eq!((number, all.as_str()), LAYOUT);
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
        store.write(&halt(number)).unwrap();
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
            units: Vec::new(),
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
            digest: [9; 32],
            ends_with_device: false,
            under: None,
            takes_pieces: false,
            by: "llm".to_owned(),
            keeps: false,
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
                units: vec!["arm".to_owned()],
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
            units: Vec::new(),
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

fn memory(origin: u64, last_input: u64) -> Memory {
    Memory {
        part: "llm".to_owned(),
        origin,
        last_input,
        last_record: 0,
        last_action: 0,
        keys: Vec::new(),
        units: Vec::new(),
    }
}

fn of_llm(number: u64) -> ActionId {
    ActionId { origin: 7, number }
}

fn sent(number: u64) -> Record {
    Record::Opened(Opened {
        id: of_llm(number),
        by: "llm".to_owned(),
        unit: "arm".to_owned(),
        device: "left".to_owned(),
        retry: 0,
        digest: [9; 32],
        ends_with_device: false,
        under: None,
        takes_pieces: false,
        keeps: true,
    })
}

fn done(number: u64) -> End {
    End {
        id: of_llm(number),
        retry: 0,
        digest: [7; 32],
        unit: "arm".to_owned(),
        keeps: true,
        what: report::What::Ended(Ended {
            outcome: Outcome::Done.into(),
            detail: b"there".to_vec(),
            ..Ended::default()
        }),
    }
}

fn settles(number: u64, ids: &[u64]) -> Record {
    Record::State(State {
        part: "llm".to_owned(),
        number,
        snapshot: false,
        data: vec![1].into(),
        inputs: Vec::new(),
        settles: ids.iter().map(|number| of_llm(*number)).collect(),
    })
}

fn written(store: &mut Store, records: &[Record]) {
    for record in records {
        store.write(record).unwrap();
    }
}

fn read_again(folder: &std::path::Path, store: Store) -> (Store, Vec<Record>) {
    drop(store);
    Store::open(folder, room()).unwrap()
}

/// What became of the actions of a part that remembers is there until the state of the part holds it.
#[test]
fn an_end_and_what_nobody_can_tell_are_kept_until_the_part_settles_them() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    let late = Input {
        part: "llm".to_owned(),
        number: 1,
        key: String::new(),
        at_unix_ns: 5,
        source: String::new(),
        trusted: true,
        what: InputWhat::Late(Report {
            key: Some(of_llm(3).into()),
            retry: 0,
            what: Some(done(3).what),
        }),
    };
    let unknown = Record::Unknown {
        id: of_llm(2),
        is_settled: false,
    };
    written(
        &mut store,
        &[
            Record::Memory(memory(7, 0)),
            sent(1),
            sent(2),
            Record::Ended(done(1)),
            unknown.clone(),
            Record::Input(late.clone()),
        ],
    );
    let (mut store, read) = read_again(folder.path(), store);
    let of_actions = |read: &[Record]| -> Vec<Record> {
        let is_of_action = |record: &&Record| {
            matches!(
                record,
                Record::Opened(_) | Record::Unknown { .. } | Record::Ended(_)
            )
        };
        read.iter().filter(is_of_action).cloned().collect()
    };
    assert_eq!(
        of_actions(&read),
        [sent(2), unknown, Record::Ended(done(1))]
    );
    assert!(read.contains(&Record::Input(late)), "{read:?}");

    written(&mut store, &[settles(1, &[1, 2])]);
    let (_, read) = read_again(folder.path(), store);
    let settled = Record::Unknown {
        id: of_llm(2),
        is_settled: true,
    };
    assert_eq!(of_actions(&read), [sent(2), settled]);
}

#[test]
fn what_is_forgotten_is_gone_and_what_is_to_be_erased_stays() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    let said = |number| {
        Record::Input(Input {
            part: "llm".to_owned(),
            number,
            key: String::new(),
            at_unix_ns: 5,
            source: "person".to_owned(),
            trusted: true,
            what: InputWhat::Said(b"words".to_vec().into()),
        })
    };
    let erasure = Erasure {
        part: "llm".to_owned(),
        origin: 7,
        units: vec!["arm".to_owned(), "eye".to_owned()],
    };
    written(
        &mut store,
        &[
            Record::Memory(memory(7, 0)),
            said(1),
            settles(1, &[]),
            sent(1),
            sent(2),
            Record::Ended(done(1)),
            Record::Forget {
                memory: memory(8, 1),
                erasure,
            },
            // It came after the forgetting began.
            said(2),
            Record::Erased {
                unit: "eye".to_owned(),
                origin: 7,
            },
        ],
    );
    let (_, read) = read_again(folder.path(), store);
    let left = Erasure {
        part: "llm".to_owned(),
        origin: 7,
        units: vec!["arm".to_owned()],
    };
    assert_eq!(
        read,
        [
            sent(2),
            // A crash before the stop is written does not leave it running.
            Record::Stopped(of_llm(2)),
            Record::Memory(memory(8, 2)),
            said(2),
            Record::Erase(left),
        ]
    );
}

#[test]
fn an_erasure_keeps_no_end_of_its_origin() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    let erasure = Erasure {
        part: "llm".to_owned(),
        origin: 7,
        units: vec!["arm".to_owned()],
    };
    written(
        &mut store,
        &[
            sent(1),
            Record::Ended(done(1)),
            Record::Erase(erasure.clone()),
        ],
    );
    let (_, read) = read_again(folder.path(), store);
    assert!(
        !read.iter().any(|record| matches!(record, Record::Ended(_))),
        "{read:?}"
    );
    assert!(read.contains(&Record::Erase(erasure)), "{read:?}");
}

/// A body where `llm` speaks to the owner over the part `desk`.
fn speaking(folder: &std::path::Path) -> Store {
    let (mut store, _) = Store::open(folder, room()).unwrap();
    let spec = Spec {
        host: Some(Host {
            from: "desk".to_owned(),
            ..Host::default()
        }),
        ..Spec::default()
    };
    let keep = Keep::default();
    store.set_spec(1, &spec.encode_to_vec(), keep).unwrap();
    for unit in ["desk", "arm"] {
        let kind = adam_link::Kind {
            name: "never.seen/limb/v1".to_owned(),
            ..adam_link::Kind::default()
        };
        let unit = Record::Unit {
            unit: unit.to_owned(),
            mark: 1,
            devices: vec![("left".to_owned(), kind)],
        };
        written(&mut store, &[unit]);
    }
    store
}

fn says(number: u64, unit: &str, arguments: Vec<u8>) -> Event {
    Event::Sent {
        by: "llm".to_owned(),
        unit: unit.to_owned(),
        device: "left".to_owned(),
        // The action that says is known by its name, whatever kind has it.
        r#type: "say".to_owned(),
        act: Act {
            r#type: 1,
            key: Some(of_llm(number).into()),
            arguments,
            ..Act::default()
        },
    }
}

fn hi() -> Vec<u8> {
    Say {
        text: "hi".to_owned(),
        ..Say::default()
    }
    .encode_to_vec()
}

fn over(number: u64, outcome: Outcome) -> Event {
    Event::Ended {
        by: "llm".to_owned(),
        id: of_llm(number),
        ended: Ended {
            outcome: outcome.into(),
            ..Ended::default()
        },
    }
}

/// The texts that the events hold, each with its key.
fn said(store: &Store) -> Vec<(String, String)> {
    let Found::Kept(events) = store.events(0, 100).unwrap() else {
        panic!("the events are gone");
    };
    let said = events.into_iter().filter_map(|event| match event.data {
        Some(Data::Said(said)) => Some((said.repeat_key, said.say.unwrap().text)),
        _ => None,
    });
    said.collect()
}

#[test]
fn what_is_said_to_the_owner_is_there_once_it_is_done() {
    let folder = tempfile::tempdir().unwrap();
    let mut store = speaking(folder.path());
    // Done, stopped, never started, no text, and on a part that the owner does not hear.
    let sends = [
        says(1, "desk", hi()),
        says(2, "desk", hi()),
        says(3, "desk", hi()),
        says(4, "desk", vec![0xff]),
        says(5, "arm", hi()),
    ];
    store.happened(&sends).unwrap();
    assert_eq!(said(&store), []);
    let never = Event::NotStarted {
        by: "llm".to_owned(),
        id: of_llm(3),
        why: NotStarted::default(),
    };
    let ends = [
        over(1, Outcome::Done),
        over(2, Outcome::Stopped),
        never,
        over(4, Outcome::Done),
        over(5, Outcome::Done),
    ];
    store.happened(&ends).unwrap();
    // The same end again says nothing more.
    store.happened(&[over(1, Outcome::Done)]).unwrap();
    let first = (format!("{:016x}-1", of_llm(1).origin), "hi".to_owned());
    assert_eq!(said(&store), [first]);
}

#[test]
fn a_kill_between_a_saying_and_its_end_neither_loses_it_nor_says_it_twice() {
    let folder = tempfile::tempdir().unwrap();
    let mut store = speaking(folder.path());
    store
        .write_with(&sent(1), &[says(1, "desk", hi())])
        .unwrap();
    drop(store);

    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    assert_eq!(said(&store), []);
    // The end is written, and the core is gone before it could tell of it beside.
    store.write(&Record::Ended(done(1))).unwrap();
    drop(store);

    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    assert_eq!(said(&store).len(), 1);
    // Both come again, together and alone.
    store
        .write_with(&Record::Ended(done(1)), &[over(1, Outcome::Done)])
        .unwrap();
    store.happened(&[over(1, Outcome::Done)]).unwrap();
    assert_eq!(said(&store).len(), 1);
}

/// The events of an action are written with the record that goes with them.
#[test]
fn an_action_has_its_events() {
    let folder = tempfile::tempdir().unwrap();
    let (mut store, _) = Store::open(folder.path(), room()).unwrap();
    let limb = Kind::parse(&package::limb()).unwrap();
    let kind = adam_link::Kind {
        name: limb.name.clone(),
        ..adam_link::Kind::default()
    };
    let unit = Record::Unit {
        unit: "arm".to_owned(),
        mark: 1,
        devices: vec![("left".to_owned(), kind)],
    };
    written(&mut store, &[unit]);
    let before = store.last_event().unwrap();
    let act = Event::Sent {
        by: "llm".to_owned(),
        unit: "arm".to_owned(),
        device: "left".to_owned(),
        r#type: "bend".into(),
        act: Act {
            r#type: 1,
            key: Some(of_llm(1).into()),
            arguments: vec![0x08, 10],
            ..Act::default()
        },
    };
    store.write_with(&sent(1), &[act]).unwrap();
    let ended = Event::Ended {
        by: "llm".to_owned(),
        id: of_llm(1),
        ended: Ended {
            outcome: Outcome::Stopped.into(),
            why: Why::Halt.into(),
            detail: vec![0; (64 << 10) + 1],
            ..Ended::default()
        },
    };
    store.happened(&[ended]).unwrap();
    let Found::Kept(events) = store.events(before, 10).unwrap() else {
        panic!("the events are gone");
    };
    let [one, other] = &events[..] else {
        panic!("{events:?}");
    };
    let Some(Data::ActionSent(one)) = &one.data else {
        panic!("{one:?}");
    };
    let content = one.content.as_ref().unwrap();
    assert_eq!(
        (&*one.brain, one.sending, &*content.device),
        ("llm", 1, "arm.left")
    );
    assert_eq!(content.r#type, limb.actions[&1].rule.name);
    let Some(Data::ActionEnded(other)) = &other.data else {
        panic!("{other:?}");
    };
    assert_eq!(other.repeat_key, one.repeat_key);
    let end = other.end.as_ref().unwrap();
    assert_eq!(
        (end.outcome(), end.reason()),
        (ContractOutcome::Cancelled, EndReason::Halt)
    );
    assert!(other.cut && end.detail.is_empty());
}

#[test]
fn a_folder_with_the_body_of_an_earlier_version_is_refused_and_left_as_it_is() {
    let folder = tempfile::tempdir().unwrap();
    let old = folder.path().join("core");
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("journal.db"), "the old body").unwrap();

    let refused = Store::open(folder.path(), room()).map(|_| ()).unwrap_err();
    let refused = refused.to_string();
    assert!(
        refused.contains(&folder.path().display().to_string())
            && refused.contains("another folder"),
        "{refused}"
    );
    let there: Vec<_> = std::fs::read_dir(folder.path())
        .unwrap()
        .map(|one| one.unwrap().file_name())
        .collect();
    assert_eq!(there, ["core"]);
    assert_eq!(
        std::fs::read(old.join("journal.db")).unwrap(),
        b"the old body"
    );
}
