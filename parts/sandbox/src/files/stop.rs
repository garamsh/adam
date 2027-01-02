//! The places at which the file tool writes. A build with the `stop-points` feature can be stopped
//! at each of them; `stop-points` beside this crate lists the names.

#[cfg(feature = "stop-points")]
pub(super) use adam_box::stop::{at, watch};

#[cfg(not(feature = "stop-points"))]
pub(super) fn at(_point: &str) {}

#[cfg(not(feature = "stop-points"))]
pub(super) fn watch(_folder: &std::path::Path) {}

#[cfg(test)]
mod tests {
    #[test]
    fn the_list_holds_each_stop_point_of_the_file_tool_once() {
        let source = [include_str!("content.rs"), include_str!("place.rs")].concat();
        let mut found = source
            .split("stop::at(\"")
            .skip(1)
            .filter_map(|rest| Some(rest.split_once('"')?.0))
            .collect::<Vec<_>>();
        found.sort_unstable();
        let listed = include_str!("../../stop-points")
            .lines()
            .collect::<Vec<_>>();
        assert_eq!(found, listed);
    }
}
