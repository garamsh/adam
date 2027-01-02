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
];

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
