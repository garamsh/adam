//! The places where the core writes to the disk. The journal commits in one function, which is told
//! the place, so a new write cannot go without one.
//!
//! A build with the `stop-points` feature can be stopped before and after each place, for tests of
//! what a death leaves; `stop-points` beside this crate lists the names. A build without it has no
//! code for that.

/// Makes the enum, its list and its names from one table, so that none can miss a place.
macro_rules! writes {
    ($($(#[$doc:meta])* $write:ident = $name:literal,)*) => {
        /// Every place in the core that writes to the disk.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Write {
            $($(#[$doc])* $write,)*
        }

        impl Write {
            /// All of them.
            pub const ALL: &[Self] = &[$(Self::$write,)*];

            /// What the core does there.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$write => $name,)*
                }
            }
        }
    };
}

writes! {
    /// The tables of a new journal.
    Schema = "schema",
    /// Room is set aside.
    ReserveTake = "reserve-take",
    /// Room set aside is given up, on a full disk.
    ReserveRelease = "reserve-release",
    /// A brain is known for the first time: its key prefix.
    BrainStart = "brain-start",
    /// The intents of actions.
    Intent = "intent",
    /// A connection said that a sending runs.
    Running = "running",
    /// A connection told how a sending ended.
    End = "end",
    /// A connection said that a sending did not start.
    NotStarted = "not-started",
    /// The core gave up on sendings: `uncertain`.
    Lost = "lost",
    /// A unit registered.
    Registered = "registered",
    /// A brain cancelled an action.
    CancelAction = "cancel-action",
    /// The host said something.
    HostSaid = "host-said",
    /// The host cancelled a brain's task.
    HostCancel = "host-cancel",
    /// The body was halted.
    Halt = "halt",
    /// A halt was ended.
    Resume = "resume",
    /// A record of a brain's state.
    Record = "record",
    /// A snapshot of a brain's state.
    Snapshot = "snapshot",
    /// A connection let go of settled keys.
    Forgotten = "forgotten",
    /// The conversation of a brain is taken out of use.
    Forget = "forget",
    /// The events of a forgotten conversation are emptied.
    EraseEvents = "erase-events",
    /// The databases are written anew without what was deleted.
    Rewrite = "rewrite",
    /// Nothing of a forgotten conversation is left on the disk.
    Wiped = "wiped",
    /// A connection deleted what it kept of a forgotten conversation.
    ActionsErased = "actions-erased",
    /// The host gave a new spec.
    Spec = "spec",
    /// Something happened that readers of the body are told.
    Event = "event",
}

#[cfg(feature = "stop-points")]
pub use points::{Side, StopFile, Stops};

#[cfg(feature = "stop-points")]
mod points {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::Write;

    /// Which side of a write.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Side {
        /// Nothing of it is on the disk.
        Before,
        /// All of it is, and nothing that follows from it has left the journal.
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

    /// Told of each pass of a stop point.
    pub trait Stops: Send {
        /// The core is at `side` of `write`.
        fn at(&self, write: Write, side: Side);
    }

    /// The file `stop/core/stop-at` in the body's folder, one line `<write>.<before|after> <which
    /// time>`. It is read at each pass, so it may be written while the core runs; with no file, or
    /// no such line, nothing happens. At that pass of that place the core sends itself `SIGSTOP`.
    #[derive(Debug)]
    pub struct StopFile {
        path: PathBuf,
        /// How often each place was passed, before and after.
        passes: [AtomicU32; 2 * Write::ALL.len()],
    }

    impl StopFile {
        /// The file of the body whose folder this is.
        pub fn new(body: &Path) -> Self {
            Self {
                path: body.join("stop/core/stop-at"),
                passes: std::array::from_fn(|_| AtomicU32::new(0)),
            }
        }
    }

    /// Whether the line names this pass.
    fn names(line: &str, write: Write, side: Side, pass: u32) -> bool {
        line.trim().split_once(' ').is_some_and(|(point, which)| {
            point.split_once('.') == Some((write.name(), side.name()))
                && which.trim().parse() == Ok(pass)
        })
    }

    impl Stops for StopFile {
        fn at(&self, write: Write, side: Side) {
            let place = 2 * write as usize + side as usize;
            let pass = self.passes[place].fetch_add(1, Ordering::SeqCst) + 1;
            if std::fs::read_to_string(&self.path).is_ok_and(|line| names(&line, write, side, pass))
            {
                // To this thread, so that it stops before it goes on: a signal to the process may
                // be taken by another thread while this one runs on into the commit. It cannot
                // fail for a signal that exists.
                let _ = nix::sys::signal::raise(nix::sys::signal::Signal::SIGSTOP);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_list_holds_every_stop_point_of_the_code() {
            let code: String = Write::ALL
                .iter()
                .flat_map(|write| {
                    [Side::Before, Side::After]
                        .map(|side| format!("{}.{}\n", write.name(), side.name()))
                })
                .collect();
            assert_eq!(include_str!("../stop-points"), code);
        }

        #[test]
        fn a_line_names_one_pass_of_one_place() {
            assert!(names("intent.before 2\n", Write::Intent, Side::Before, 2));
            for line in [
                "intent.before 1",
                "intent.after 2",
                "end.before 2",
                "intent.before",
                "",
            ] {
                assert!(!names(line, Write::Intent, Side::Before, 2), "{line}");
            }
        }
    }
}
