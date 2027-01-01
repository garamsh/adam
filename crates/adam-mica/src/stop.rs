//! The places where the connection writes to the disk of a computer. Each write goes through [`at`],
//! which is told the place.
//!
//! A build with the `stop-points` feature can be stopped before and after each place, for tests of
//! what a death leaves; `stop-points` beside this crate lists the names. A build without it, as every
//! release build is, has no code for that.

/// Makes the enum, its list and its names from one table, so that none can miss a place.
macro_rules! writes {
    ($($(#[$doc:meta])* $write:ident = $name:literal,)*) => {
        /// Every place where the connection writes.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Write {
            $($(#[$doc])* $write,)*
        }

        #[cfg(feature = "stop-points")]
        impl Write {
            const ALL: &[Self] = &[$(Self::$write,)*];

            const fn name(self) -> &'static str {
                match self {
                    $(Self::$write => $name,)*
                }
            }
        }
    };
}

writes! {
    /// The folder of the connection's memory and the mark in it.
    Mark = "mark",
    /// A command's folder, and its supervisor.
    Start = "start",
    /// Where a new file is first written, so that it can be removed.
    Note = "note",
    /// A new file under its temporary name.
    Content = "content",
    /// The new file's real name.
    Link = "link",
    /// A change to a file.
    Patch = "patch",
    /// A removal of a file.
    Remove = "remove",
    /// The mark of a cancel or a halt.
    Stop = "stop",
    /// The mark that a question leaves, so that a late command never starts.
    Ask = "ask",
    /// The removal of what an action left.
    Forget = "forget",
    /// The removal of all that a forgotten conversation left.
    Erase = "erase",
}

/// Does a write, with a stop point on each side of it.
pub(crate) async fn at<T>(write: Write, call: impl Future<Output = T>) -> T {
    #[cfg(feature = "stop-points")]
    points::pass(write, points::Side::Before);
    #[cfg(not(feature = "stop-points"))]
    let _ = write;
    let done = call.await;
    #[cfg(feature = "stop-points")]
    points::pass(write, points::Side::After);
    done
}

/// The file the launcher of a test build mounts into the plugin's box, one line
/// `<write>.<before|after> <which time>` for each stop wanted. It is read at each pass, so it may be
/// written while the plugin runs; with no file, or no such line, nothing happens. At that pass of
/// that place the plugin sends itself `SIGSTOP`.
#[cfg(feature = "stop-points")]
mod points {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::Write;

    const FILE: &str = "/run/adam/stop/stop-at";

    #[derive(Clone, Copy, Debug)]
    pub(super) enum Side {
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

    /// Whether one of the lines names this pass.
    fn names(file: &str, write: Write, side: Side, pass: u32) -> bool {
        file.lines().any(|line| {
            line.trim().split_once(' ').is_some_and(|(point, which)| {
                point.split_once('.') == Some((write.name(), side.name()))
                    && which.trim().parse() == Ok(pass)
            })
        })
    }

    pub(super) fn pass(write: Write, side: Side) {
        /// How often each place was passed, before and after.
        static PASSES: [AtomicU32; 2 * Write::ALL.len()] =
            [const { AtomicU32::new(0) }; 2 * Write::ALL.len()];
        let place = 2 * write as usize + side as usize;
        let pass = PASSES[place].fetch_add(1, Ordering::SeqCst) + 1;
        if std::fs::read_to_string(FILE).is_ok_and(|file| names(&file, write, side, pass)) {
            // To this thread, so that it stops before it goes on. It cannot fail for a signal that
            // exists.
            let _ = nix::sys::signal::raise(nix::sys::signal::Signal::SIGSTOP);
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
            assert!(names(
                "ask.after 1\nstart.before 2\n",
                Write::Start,
                Side::Before,
                2
            ));
            for line in [
                "start.before 1",
                "start.after 2",
                "ask.before 2",
                "start.before",
                "",
            ] {
                assert!(!names(line, Write::Start, Side::Before, 2), "{line}");
            }
        }
    }
}
