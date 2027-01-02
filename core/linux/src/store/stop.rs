//! The places of the store at which a crash could matter. A build with the `stop-points` feature
//! can be stopped at each of them; `stop-points` beside this crate lists the names.

#[cfg(feature = "stop-points")]
pub(super) use adam_box::stop::{at, watch};

#[cfg(not(feature = "stop-points"))]
pub(super) fn at(_point: &str) {}

#[cfg(not(feature = "stop-points"))]
pub(super) fn watch(_folder: &std::path::Path) {}

/// The names of the two places around one commit.
#[derive(Clone, Copy)]
pub(super) struct Write {
    pub(super) before: &'static str,
    pub(super) after: &'static str,
}

macro_rules! write_at {
    ($name:ident, $point:literal) => {
        pub(super) const $name: Write = Write {
            before: concat!($point, ".before"),
            after: concat!($point, ".after"),
        };
    };
}

write_at!(RECORD, "record");
write_at!(RECORD_AND_EVENTS, "record-and-events");
write_at!(EVENTS, "events");
write_at!(SPEC, "spec");
write_at!(FORGET_NOTHING, "forget-nothing");
write_at!(FORGET_EMPTY, "forget-empty");
write_at!(FORGET_DONE, "forget-done");

#[cfg(test)]
mod tests {
    #[test]
    fn the_list_holds_each_stop_point_of_the_store_once() {
        let source = [
            include_str!("../store.rs"),
            include_str!("forget.rs"),
            include_str!("reserve.rs"),
        ]
        .concat();
        let mut found = [
            super::RECORD,
            super::RECORD_AND_EVENTS,
            super::EVENTS,
            super::SPEC,
            super::FORGET_NOTHING,
            super::FORGET_EMPTY,
            super::FORGET_DONE,
        ]
        .iter()
        .flat_map(|write| [write.before, write.after])
        .chain(
            source
                .split("stop::at(\"")
                .skip(1)
                .filter_map(|rest| Some(rest.split_once('"')?.0)),
        )
        .collect::<Vec<_>>();
        found.sort_unstable();
        let listed = include_str!("../../stop-points")
            .lines()
            .collect::<Vec<_>>();
        assert_eq!(found, listed);
    }
}
