//! The programs of a Pod in a cluster: `adam-launcher` and `adam-wrapper`, each plugin in a
//! container of its own. It needs `kubectl` and a cluster, and programs that need no library, so
//! `make test-cluster` runs it and `cargo test` does not.
//!
//! The test program drives the cluster, is the core of the Pod, and is the plugin.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

#[path = "wrapper/core.rs"]
mod core;
#[path = "wrapper/probe.rs"]
mod probe;

#[path = "cluster/drive.rs"]
mod drive;
#[path = "cluster/inside.rs"]
mod inside;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("probe") => {
            probe::run(args.get(1..).unwrap_or_default());
            return ExitCode::from(7);
        }
        // A container that only holds what the others mount.
        Some("hold") => loop {
            std::thread::park();
        },
        Some("core") => inside::run(),
        _ => drive::run(),
    }
    ExitCode::SUCCESS
}
