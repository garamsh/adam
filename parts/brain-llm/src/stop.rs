//! The places where the brain writes to the Link. A build with the `stop-points` feature can be
//! stopped before a write and after its acknowledgement, for tests of what a death leaves;
//! `stop-points` beside this crate lists the names. A build without it, as every release build is,
//! has no code for that.

use std::sync::atomic::{AtomicU32, Ordering};

use rustix::process::{Signal, getpid, kill_process};

use crate::mind::Record;

/// Makes the name of each record and the list of all names from one table. The `match` has no rest
/// arm, so a new record does not build until it has a name.
macro_rules! places {
    ($($record:ident = $name:literal,)*) => {
        /// The names of the places: one for each record, and the snapshot.
        const NAMES: &[&str] = &[$($name,)* "snapshot"];

        fn name(record: &Record) -> &'static str {
            match record {
                $(Record::$record { .. } => $name,)*
            }
        }
    };
}

places! {
    TooLong = "too-long",
    Summary = "summary",
    Ended = "ended",
    Late = "late",
    Shrink = "shrink",
    Noted = "noted",
    Went = "went",
    Heard = "heard",
    Prefix = "prefix",
    Answer = "answer",
    Asking = "asking",
    Spent = "spent",
    Intent = "intent",
    Result = "result",
    Said = "said",
    Moved = "moved",
    Unsaid = "unsaid",
    Stop = "stop",
}

/// The file that a test mounts into the brain's box, one line `<name>.<before|after> <which time>`
/// for each stop wanted. It is read at each pass, so it may be written while the brain runs; with
/// no file, or no such line, nothing happens.
const FILE: &str = "/run/adam/stop/stop-at";

#[derive(Clone, Copy, Debug)]
pub(crate) enum Side {
    Before,
    After,
}

impl Side {
    const fn name(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

/// The name of the place where a record is written, from the bytes that are written.
pub(crate) fn record(data: &[u8]) -> Option<&'static str> {
    serde_json::from_slice(data)
        .ok()
        .map(|record| name(&record))
}

/// Whether one of the lines names this pass.
fn names(file: &str, place: &str, side: Side, pass: u32) -> bool {
    file.lines().any(|line| {
        line.trim().split_once(' ').is_some_and(|(point, which)| {
            point.split_once('.') == Some((place, side.name())) && which.trim().parse() == Ok(pass)
        })
    })
}

/// Passes a place, and stops the process there if the file asks for this pass.
pub(crate) fn pass(place: &str, side: Side) {
    /// How often each place was passed, before and after.
    static PASSES: [AtomicU32; 2 * NAMES.len()] = [const { AtomicU32::new(0) }; 2 * NAMES.len()];
    let Some(index) = NAMES.iter().position(|name| *name == place) else {
        return;
    };
    let passed = PASSES[2 * index + side as usize].fetch_add(1, Ordering::SeqCst) + 1;
    if std::fs::read_to_string(FILE).is_ok_and(|file| names(&file, place, side, passed)) {
        // It cannot fail for a signal to the process itself.
        let _ = kill_process(getpid(), Signal::STOP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_holds_every_stop_point_of_the_code() {
        let code: String = NAMES
            .iter()
            .flat_map(|place| {
                [Side::Before, Side::After].map(|side| format!("{place}.{}\n", side.name()))
            })
            .collect();
        assert_eq!(include_str!("../stop-points"), code);
    }

    #[test]
    fn a_place_is_named_by_the_record_that_is_written() {
        for (written, expected) in [(Record::Asking, "asking"), (Record::Said, "said")] {
            let data = serde_json::to_vec(&written).expect("a record");
            assert_eq!(record(&data), Some(expected));
        }
    }

    #[test]
    fn a_line_names_one_pass_of_one_place() {
        assert!(names(
            "said.after 1\nintent.before 2\n",
            "intent",
            Side::Before,
            2
        ));
        for line in [
            "intent.before 1",
            "intent.after 2",
            "said.before 2",
            "intent.before",
            "",
        ] {
            assert!(!names(line, "intent", Side::Before, 2), "{line}");
        }
    }
}
