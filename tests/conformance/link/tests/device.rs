//! The fake device side passes the suite, and each fault that it can be given is caught by the check of the rule
//! that it breaks.

use std::path::PathBuf;

use adam_conformance_link::check::Check;
use adam_conformance_link::fake::device::Broken;
use adam_conformance_link::subject::Subject;
use adam_conformance_link::suite::device::CHECKS;

fn fake(arguments: &[&str]) -> Subject {
    Subject {
        program: PathBuf::from(env!("CARGO_BIN_EXE_adam-conformance-link")),
        arguments: ["fake", "device"]
            .iter()
            .chain(arguments)
            .map(ToString::to_string)
            .collect(),
    }
}

/// The rule that each fault breaks.
fn rule(broken: Broken) -> &'static str {
    match broken {
        Broken::SpeaksBeforeAnswer => "hello_comes_first",
        Broken::HelloOnce => "hello_is_said_again",
        Broken::LongWord => "words_fit",
        Broken::Silent => "it_is_heard_of",
        Broken::DeafToLoss => "a_lost_core_is_seen",
        Broken::KeepsOldMark => "a_new_mark_is_taken",
        Broken::ForgetsButKeepsMark => "a_kill_is_told_truly",
        Broken::BreaksItsPromise => "never_started_is_a_promise",
        Broken::AnyEpoch => "an_old_epoch_does_not_start",
        Broken::AnyArguments => "unknown_arguments_do_not_start",
        Broken::IgnoresStop => "a_stop_stops",
        Broken::ForgetsEarlyStop => "a_stop_can_come_first",
        Broken::NoStopped => "a_halt_is_confirmed",
        Broken::EndsOnUnknownWord => "an_unknown_word_is_passed_over",
        Broken::IgnoresSettle => "settled_makes_room",
        Broken::WrongRetry => "a_report_names_its_sending",
    }
}

fn named(name: &str) -> Option<&'static Check> {
    CHECKS.iter().find(|check| check.name == name)
}

#[test]
fn the_fake_passes_every_check() {
    let subject = fake(&[]);
    let failed: Vec<_> = std::thread::scope(|scope| {
        let running: Vec<_> = CHECKS
            .iter()
            .map(|check| (check.name, scope.spawn(|| check.pass(&subject))))
            .collect();
        running
            .into_iter()
            .filter_map(|(name, thread)| match thread.join() {
                Ok(Ok(())) => None,
                Ok(Err(why)) => Some(format!("{name}: {}", why.0)),
                Err(_) => Some(format!("{name}: the check panicked")),
            })
            .collect()
    });
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn each_fault_is_caught_by_the_check_of_its_rule() {
    let passed: Vec<_> = std::thread::scope(|scope| {
        let running: Vec<_> = Broken::ALL
            .iter()
            .map(|(name, broken)| {
                let caught = scope.spawn(move || {
                    let check = named(rule(*broken));
                    check.is_some_and(|check| check.pass(&fake(&["--broken", name])).is_err())
                });
                (*name, caught)
            })
            .collect();
        running
            .into_iter()
            .filter_map(|(name, thread)| (!thread.join().unwrap_or(false)).then_some(name))
            .collect()
    });
    assert!(passed.is_empty(), "not caught: {passed:?}");
}
