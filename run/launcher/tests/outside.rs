//! The programs outside every box, and what a box is put together of.

use std::os::unix::fs::symlink;
use std::process::{Command, Stdio};

use adam_box::Content;
use adam_launcher::{Mounts, program_of};

/// Waits for the kernel to have the arguments, which can be after the start returns.
fn said(pid: u32) {
    let path = format!("/proc/{pid}/cmdline");
    while !std::fs::read(&path).is_ok_and(|line| line.ends_with(b"30\0")) {
        std::thread::yield_now();
    }
}

#[test]
fn a_program_is_known_by_its_file_and_by_the_name_it_was_started_by() {
    let folder = tempfile::tempdir().expect("a folder");
    let sleep = std::fs::canonicalize("/usr/bin/sleep").expect("sleep");
    let name = folder.path().join("sleep");
    symlink(&sleep, &name).expect("a link");
    let mut child = Command::new(&name)
        .arg("30")
        .stdin(Stdio::null())
        .spawn()
        .expect("started");
    said(child.id());
    let found = program_of("the core", child.id());
    child.kill().expect("killed");
    child.wait().expect("ended");
    let program = found.expect("known");
    assert_eq!(program.names, [sleep, name]);
}

#[test]
fn a_name_that_does_not_lead_to_the_file_does_not_count() {
    use std::os::unix::process::CommandExt as _;
    let mut child = Command::new("/usr/bin/sleep")
        .arg0("/usr/bin/true")
        .arg("30")
        .spawn()
        .expect("started");
    said(child.id());
    let found = program_of("the core", child.id());
    child.kill().expect("killed");
    child.wait().expect("ended");
    let unknown = found.expect_err("the name lies");
    assert_eq!(unknown.found.expect("the file").names.len(), 1);
}

#[test]
fn a_box_holds_in_order_what_was_put_in_it() {
    let folder = tempfile::tempdir().expect("a folder");
    let real = folder.path().canonicalize().expect("its path");
    let mut mounts = Mounts::of_the_machine(7, 8);
    let file = adam_box::open_behind_no_link(&real).expect("opened");
    mounts.source("/work", &real, file, true).expect("put in");
    mounts.own("/own", &real, false).expect("put in");
    symlink(&real, real.join("link")).expect("a link");
    assert!(mounts.own("/linked", &real.join("link"), false).is_err());

    let list = mounts.list();
    let targets: Vec<&str> = list.iter().map(|m| m.target.as_str()).collect();
    assert_eq!(
        &targets[..6],
        [
            "/etc/passwd",
            "/etc/group",
            "/etc/hosts",
            "/etc/nsswitch.conf",
            "/work",
            "/own"
        ]
    );
    assert!(matches!(
        list.get(4).map(|m| &m.content),
        Some(Content::Open { writable: true, .. })
    ));
    assert_eq!(mounts.sources().len(), 1);
}
