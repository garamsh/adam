//! What the launcher keeps on the disk.

use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;

use adam_launcher::{
    Commands, Layout, Machine, MachineError, ProgramError, Programs, agent_folder, own_mark,
};
use sha2::{Digest as _, Sha256};

#[test]
fn a_key_and_a_unit_outside_a_box_are_not_at_once() {
    let folder = tempfile::tempdir().expect("a folder");
    let one = Machine::at(folder.path().join("machine"));
    let other = Machine::at(folder.path().join("machine"));

    let brain = one.brain_with_key().expect("nothing acts outside");
    let second = other.brain_with_key().expect("many brains may hold it");
    assert!(matches!(other.unit_outside(), Err(MachineError::KeyHere)));
    drop(brain);
    assert!(matches!(other.unit_outside(), Err(MachineError::KeyHere)));
    drop(second);

    let unit = other
        .unit_outside()
        .expect("a lock that was let go is free at once");
    assert!(matches!(
        one.brain_with_key(),
        Err(MachineError::OutsideHere)
    ));
    drop(unit);
    one.brain_with_key().expect("free again");
}

#[test]
fn the_mark_is_made_once_and_a_folder_has_a_new_identity_each_time_it_is_made() {
    let body = tempfile::tempdir().expect("a folder");
    let at = Layout::of(body.path());
    std::fs::create_dir_all(at.agent()).expect("the folders");

    let mark = own_mark(&at).expect("a mark");
    assert_eq!(own_mark(&at).expect("the mark"), mark);

    let first = agent_folder(&at).expect("a folder");
    assert_eq!(first.len(), 32);
    assert_eq!(agent_folder(&at).expect("the folder"), first);
    std::fs::remove_dir(at.made()).expect("removed");
    assert_ne!(agent_folder(&at).expect("a new folder"), first);

    std::fs::write(at.mark(), b"short").expect("spoiled");
    assert!(own_mark(&at).is_err());
}

#[test]
fn only_the_program_of_the_digest_is_given_and_a_changed_copy_is_made_again() {
    let folder = tempfile::tempdir().expect("a folder");
    let source = folder.path().join("program");
    std::fs::write(&source, b"#!/bin/sh\n").expect("a program");
    let digest = Sha256::digest(b"#!/bin/sh\n");
    let store = Programs::at(folder.path().join("store"));

    let other = Sha256::digest(b"another");
    assert!(matches!(
        store.open(&source, &other),
        Err(ProgramError::AnotherDigest(_))
    ));
    assert!(matches!(
        store.open(&source, b""),
        Err(ProgramError::NoDigest)
    ));
    let unclean = folder.path().join("store/../program");
    assert!(matches!(
        store.open(&unclean, &digest),
        Err(ProgramError::Path(_))
    ));

    let read = |mut file: std::fs::File| {
        let mut content = String::new();
        file.read_to_string(&mut content).expect("read");
        content
    };
    assert_eq!(
        read(store.open(&source, &digest).expect("stored")),
        "#!/bin/sh\n"
    );
    let held: Vec<_> = std::fs::read_dir(folder.path().join("store"))
        .expect("the store")
        .map(|entry| entry.expect("an entry").path())
        .collect();
    let [copy] = held.as_slice() else {
        panic!("one copy and nothing that was left over: {held:?}");
    };

    std::fs::set_permissions(copy, std::fs::Permissions::from_mode(0o700)).expect("writable");
    std::fs::write(copy, b"changed").expect("changed");
    assert_eq!(
        read(store.open(&source, &digest).expect("made again")),
        "#!/bin/sh\n"
    );

    store.drop_all_but(&[&digest]).expect("kept");
    assert!(copy.exists());
    store.drop_all_but(&[]).expect("dropped");
    assert!(!copy.exists());
}

#[test]
fn the_memory_mark_is_kept_with_the_records_of_boxes_and_lost_with_them() {
    let body = tempfile::tempdir().expect("a folder");
    let at = Layout::of(body.path());
    std::fs::create_dir_all(at.boxes()).expect("the folder");
    let commands = Commands::of(at.clone());

    assert_eq!(commands.memory_mark().expect("none"), 0);
    commands.keep_mark(7).expect("kept");
    commands.keep_mark(u64::MAX).expect("another");
    assert_eq!(
        Commands::of(at.clone()).memory_mark().expect("it"),
        u64::MAX
    );
    // It is the record of no box.
    assert!(commands.all().expect("the boxes").0.is_empty());

    std::fs::remove_dir_all(at.boxes()).expect("removed");
    std::fs::create_dir_all(at.boxes()).expect("made again");
    assert_eq!(commands.memory_mark().expect("none"), 0);
}
