//! Each fake side passes its suite, and each fault that it can be given is caught by the check of the rule that
//! it breaks.

use std::path::PathBuf;

use adam_conformance_link::check::Check;
use adam_conformance_link::fake::{core, device, user};
use adam_conformance_link::subject::Subject;
use adam_conformance_link::suite;

fn fake(side: &str, arguments: &[&str]) -> Subject {
    Subject {
        program: PathBuf::from(env!("CARGO_BIN_EXE_adam-conformance-link")),
        arguments: ["fake", side]
            .iter()
            .chain(arguments)
            .map(ToString::to_string)
            .collect(),
    }
}

/// The checks that fail against the fake that keeps the contract, with why.
fn failed(side: &str, checks: &[Check]) -> Vec<String> {
    let subject = fake(side, &[]);
    std::thread::scope(|scope| {
        let running: Vec<_> = checks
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
    })
}

/// The faults that the check of their rule does not notice.
fn not_caught(side: &str, checks: &[Check], faults: &[(&str, &str)]) -> Vec<String> {
    std::thread::scope(|scope| {
        let running: Vec<_> = faults
            .iter()
            .map(|(fault, rule)| {
                let caught = scope.spawn(move || {
                    let check = checks.iter().find(|check| check.name == *rule);
                    let broken = fake(side, &["--broken", fault]);
                    check.is_some_and(|check| check.pass(&broken).is_err())
                });
                (*fault, caught)
            })
            .collect();
        running
            .into_iter()
            .filter_map(|(fault, thread)| (!thread.join().unwrap_or(false)).then(|| fault.into()))
            .collect()
    })
}

/// The rule that each fault of the side with devices breaks.
fn device_rule(broken: device::Broken) -> &'static str {
    use device::Broken;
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
        Broken::ReadyTooSoon => "what_is_ready_starts_at_once",
        Broken::RunsAgain | Broken::ClaimsDone => "an_action_runs_once",
        Broken::SaysEndTwice => "an_end_is_said_once_and_kept",
        Broken::WaitsForReader => "a_stop_is_heard_while_nobody_reads",
        Broken::DropsEndsWhenFull => "a_full_device_loses_no_end",
    }
}

/// The rule that each fault of the using side breaks.
fn user_rule(broken: user::Broken) -> &'static str {
    use user::Broken;
    match broken {
        Broken::SpeaksBeforeAnswer => "hello_comes_first",
        Broken::HelloOnce => "hello_is_said_again",
        Broken::LongWord => "words_fit",
        Broken::Silent => "it_is_heard_of",
        Broken::DeafToLoss => "a_lost_core_is_seen",
        Broken::NoRegistered => "a_unit_is_answered",
        Broken::AnyEpoch => "it_acts_on_what_it_was_told",
        Broken::SameNumber => "no_key_is_used_twice",
        Broken::KeepsOrigin => "a_new_session_has_its_own_keys",
        Broken::SendsAgain => "what_nobody_can_tell_is_not_sent_again",
        Broken::SettlesEarly => "an_open_action_is_not_settled",
        Broken::EndsOnUnknownWord => "an_unknown_word_is_passed_over",
        Broken::NeverSettles | Broken::SettlesOnce => "an_end_is_settled_each_time",
    }
}

#[test]
fn the_fake_side_with_devices_passes_every_check() {
    let failed = failed("device", &suite::device::CHECKS);
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn the_fake_using_side_passes_every_check() {
    let failed = failed("user", &suite::user::CHECKS);
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn each_fault_of_a_side_with_devices_is_caught_by_the_check_of_its_rule() {
    let faults: Vec<_> = device::Broken::ALL
        .iter()
        .map(|(name, broken)| (*name, device_rule(*broken)))
        .collect();
    let passed = not_caught("device", &suite::device::CHECKS, &faults);
    assert!(passed.is_empty(), "not caught: {passed:?}");
}

#[test]
fn each_fault_of_a_using_side_is_caught_by_the_check_of_its_rule() {
    let faults: Vec<_> = user::Broken::ALL
        .iter()
        .map(|(name, broken)| (*name, user_rule(*broken)))
        .collect();
    let passed = not_caught("user", &suite::user::CHECKS, &faults);
    assert!(passed.is_empty(), "not caught: {passed:?}");
}

/// The rule that each fault of the core breaks.
fn core_rule(broken: core::Broken) -> &'static str {
    use core::Broken;
    match broken {
        Broken::NoHello => "a_part_is_answered",
        Broken::TellsNoDevices => "a_device_is_told_to_its_user",
        Broken::Silent => "the_core_is_heard_of",
        Broken::NeverSettles => "an_action_goes_there_and_back",
        Broken::ActsTwice => "an_action_sent_again_goes_once",
        Broken::SaysDone => "what_a_lost_device_did_is_unknown",
        Broken::SlowStop => "a_stop_goes_before_what_waits",
        Broken::WaitsForReader => "a_stop_passes_a_part_that_reads_nothing",
        Broken::CutsAll => "a_part_over_a_limit_is_cut_off_alone",
        Broken::CountsOn => "a_limit_is_counted_anew_in_a_new_session",
        Broken::TrustsNoEnd | Broken::BelievesTheDeviceSide | Broken::TrustsByAStream => {
            "an_end_is_trusted_where_the_spec_trusts_the_device"
        }
        Broken::NamesNoParts => "ready_names_the_parts_that_have_not_registered",
    }
}

#[test]
fn the_fake_core_passes_every_check() {
    let failed = failed("core", &suite::core::CHECKS);
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn each_fault_of_a_core_is_caught_by_the_check_of_its_rule() {
    let faults: Vec<_> = core::Broken::ALL
        .iter()
        .map(|(name, broken)| (*name, core_rule(*broken)))
        .collect();
    let passed = not_caught("core", &suite::core::CHECKS, &faults);
    assert!(passed.is_empty(), "not caught: {passed:?}");
}
