//! The core dies before and after each place that writes, while a brain, a connection and a host
//! live on. Each time the work ends as without a death: nothing is lost and nothing runs twice.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[path = "recovery/world.rs"]
mod world;

use std::panic::{AssertUnwindSafe, catch_unwind};

use adam_core::stop::{Side, Write};
use world::{DieOnce, World};

fn run_with(at: Option<(Write, Side)>) {
    let folder = tempfile::tempdir().unwrap();
    let stops = DieOnce::new(folder.path(), at);
    let mut world = World::new(folder.path(), stops.clone());
    let first = catch_unwind(AssertUnwindSafe(|| {
        world.start().unwrap();
        world.run().unwrap();
    }));
    if first.is_err() {
        assert!(stops.died(), "{at:?} failed for another reason");
        world.start().unwrap();
        world.run().unwrap();
    }
    assert_eq!(at.is_some(), stops.died(), "{at:?} was never reached");
    world.check().unwrap();
}

#[test]
fn the_work_ends_well_without_a_death() {
    run_with(None);
}

/// Every write of a disk that is not full. Giving up the room set aside is in `full_disk.rs`.
fn writes() -> impl Iterator<Item = Write> {
    Write::ALL
        .iter()
        .copied()
        .filter(|&write| write != Write::ReserveRelease)
}

#[test]
fn a_death_before_any_write_loses_nothing_and_repeats_nothing() {
    for write in writes() {
        run_with(Some((write, Side::Before)));
    }
}

#[test]
fn a_death_after_any_write_loses_nothing_and_repeats_nothing() {
    for write in writes() {
        run_with(Some((write, Side::After)));
    }
}
