//! A wrapper as the first process of a container, which bubblewrap makes without any privilege, and
//! a launcher that this test stands in for. The container holds made-up files alone.
//!
//! The test program is also the wrapper of its containers, the program that becomes the plugin, and
//! the plugin.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

#[path = "wrapper/cluster.rs"]
mod cluster;
#[path = "wrapper/core.rs"]
mod core;
#[path = "wrapper/pod.rs"]
mod pod;
#[path = "wrapper/probe.rs"]
mod probe;

use std::process::ExitCode;

type Test = (&'static str, fn());

const TESTS: &[Test] = &[
    (
        "the_launcher_of_a_pod_runs_a_plugin_through_its_wrapper",
        cluster::runs_a_plugin,
    ),
    (
        "a_plugin_reaches_only_what_is_its_own",
        pod::reaches_only_its_own,
    ),
    (
        "a_plugin_gets_no_rights_and_few_processes",
        pod::gives_no_rights,
    ),
    (
        "nothing_mounted_in_tmp_is_emptied",
        pod::empties_nothing_mounted_in_tmp,
    ),
    ("a_plugin_starts_as_on_a_pc", pod::starts_as_on_a_pc),
    (
        "nothing_of_one_start_is_left_for_the_next",
        pod::nothing_left_for_the_next,
    ),
    (
        "a_stopped_plugin_is_ended_with_its_children",
        pod::ended_with_its_children,
    ),
    ("a_plugin_outlives_its_launcher", pod::outlives_its_launcher),
    (
        "a_container_that_is_to_stop_ends_its_plugin",
        pod::stops_with_its_container,
    ),
    ("a_wrapper_that_is_shut_out_ends", pod::ends_when_shut_out),
    ("it_is_not_for_root", pod::not_for_root),
    (
        "a_container_that_holds_more_than_the_spec_gives_is_refused",
        pod::holds_no_more,
    ),
    (
        "a_start_that_cannot_be_kept_in_is_refused",
        pod::refuses_starts,
    ),
    (
        "nothing_starts_where_the_node_has_no_landlock",
        pod::starts_nothing_without_landlock,
    ),
    (
        "a_wrapper_waits_in_line_for_its_launcher",
        pod::waits_in_line,
    ),
    (
        "the_example_pod_keeps_what_holds_the_plugins_apart",
        keeps_the_plugins_apart,
    ),
];

/// `packaging/deploy/pod.yaml` has what the walls of a Pod come from. It is read by its lines,
/// which is enough for a file of this repository.
fn keeps_the_plugins_apart() {
    let pod = include_str!("../../../packaging/deploy/pod.yaml");
    let block = |from: &str, to: &str| {
        let begin = pod.find(from).expect(from);
        let rest = &pod[begin..];
        &rest[..rest.find(to).expect(to)]
    };
    let shared = block("\nspec:\n", "\n  containers:\n");
    for line in [
        "automountServiceAccountToken: false",
        "shareProcessNamespace: false",
        "hostUsers: false",
        "runAsNonRoot: true",
        "runAsUser: 65532",
        "runAsGroup: 65532",
        "fsGroup: 65532",
        "type: RuntimeDefault",
    ] {
        assert!(shared.contains(line), "{line}");
    }
    let closed = block("securityContext: &closed", "resources:");
    for line in [
        "allowPrivilegeEscalation: false",
        "readOnlyRootFilesystem: true",
        "drop: [ALL]",
    ] {
        assert!(closed.contains(line), "{line}");
    }
    assert!(!pod.contains("privileged:") && !pod.contains("add:"));
    let launcher = block("- name: launcher\n", "- name: brain\n");
    assert!(launcher.contains("securityContext: *closed"));

    // A plugin's processes are counted for it alone, and it writes in /tmp only.
    let brain = block("- name: brain\n", "\n  volumes:\n");
    assert!(brain.contains("<<: *closed\n        runAsUser: 65533"));
    let mounts: Vec<&str> = brain
        .split_once("volumeMounts:")
        .expect("mounts")
        .1
        .split("- name: ")
        .skip(1)
        .collect();
    assert!(!mounts.is_empty());
    for mount in &mounts {
        let temporary = mount.contains("mountPath: /tmp");
        assert_ne!(temporary, mount.contains("readOnly: true"), "{mount}");
    }
    // Nothing of the body, and no other wrapper's folder, is in it.
    for volume in ["name: body", "name: brain-wrapper"] {
        assert_eq!(
            brain.contains(volume),
            volume == "name: brain-wrapper",
            "{volume}"
        );
    }
    assert!(
        block("- name: brain-tmp\n      emptyDir:", "- name: brain-key").contains("medium: Memory")
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some(adam_pod::VERB) if args.len() == 1 => {
            return ExitCode::from(u8::try_from(adam_pod::enter()).unwrap_or(1));
        }
        Some("wrapper") => return pod::wrap(args.get(1..).unwrap_or_default()),
        Some("probe") => {
            probe::run(args.get(1..).unwrap_or_default());
            return ExitCode::from(7);
        }
        _ => {}
    }
    // As the harness of `cargo test`: a word names the tests to run.
    let only = args.iter().find(|arg| !arg.starts_with('-'));
    for (name, test) in TESTS {
        if only.is_none_or(|only| name.contains(only.as_str())) {
            println!("test {name} ...");
            test();
            println!("test {name} ... ok");
        }
    }
    ExitCode::SUCCESS
}
