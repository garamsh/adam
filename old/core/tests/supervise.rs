// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use adam_core::supervise::{Do, Launcher, Plugin};

const SECOND: i64 = 1_000_000_000;
const STEP: i64 = SECOND / 10;

fn start(plugin: &mut Plugin, now: i64) -> String {
    match plugin.tick(now) {
        Some(Do::Start { instance }) => instance,
        other => panic!("not a start: {other:?}"),
    }
}

/// A plugin that said Hello at time 0.
fn running() -> (Plugin, String) {
    let mut plugin = Plugin::new("run");
    let instance = start(&mut plugin, 0);
    assert!(plugin.hello(0));
    (plugin, instance)
}

/// Lets time pass and answers every ping until `hung_at`. Returns when the end was asked.
fn ticks_until_end(plugin: &mut Plugin, from: i64, hung_at: i64) -> i64 {
    let mut now = from;
    loop {
        match plugin.tick(now) {
            Some(Do::Ping { number }) if now < hung_at => plugin.pong(number, now),
            Some(Do::End { .. }) => return now,
            _ => {}
        }
        now += STEP;
        assert!(now < from + 600 * SECOND, "no end was asked");
    }
}

#[test]
fn a_plugin_that_answers_is_left_running() {
    let (mut plugin, _) = running();
    let mut pings = 0;
    for tick in 0..600 {
        match plugin.tick(tick * STEP) {
            Some(Do::Ping { number }) => {
                pings += 1;
                plugin.pong(number, tick * STEP);
            }
            None => {}
            other => panic!("{other:?}"),
        }
    }

    assert_eq!(pings, 29);
}

#[test]
fn a_hung_plugin_is_ended_within_ten_seconds_and_started_again() {
    let (mut plugin, first) = running();
    let hung_at = 21 * SECOND;

    let asked = ticks_until_end(&mut plugin, 0, hung_at);

    assert!(asked > hung_at && asked - hung_at <= 10 * SECOND, "{asked}");
    assert_eq!(
        plugin.tick(asked + STEP),
        None,
        "started before it was gone"
    );
    assert!(plugin.ended(&first, asked + SECOND));
    let second = start(&mut plugin, asked + SECOND);
    assert_ne!(first, second);
}

#[test]
fn a_pong_that_answers_no_ping_keeps_nothing_alive() {
    let (mut plugin, _) = running();
    let mut now = 0;
    while !matches!(plugin.tick(now), Some(Do::End { .. })) {
        plugin.pong(1000, now);
        now += STEP;
        assert!(now < 20 * SECOND);
    }
}

#[test]
fn a_pong_counts_once() {
    let (mut plugin, _) = running();
    let ended = loop_of_one_pong(&mut plugin);
    assert_eq!(ended, 10 * SECOND);
}

/// Answers the first ping again at each later one. Returns when the end was asked.
fn loop_of_one_pong(plugin: &mut Plugin) -> i64 {
    let mut now = 0;
    loop {
        match plugin.tick(now) {
            Some(Do::Ping { .. }) => plugin.pong(1, now),
            Some(Do::End { .. }) => return now,
            _ => {}
        }
        now += STEP;
        assert!(now < 60 * SECOND, "no end was asked");
    }
}

#[test]
fn the_time_for_the_hello_begins_when_the_launcher_says_that_the_plugin_runs() {
    let mut plugin = Plugin::new("run");
    let instance = start(&mut plugin, 0);
    assert_eq!(plugin.tick(30 * SECOND), None);
    plugin.started("another", 30 * SECOND);
    plugin.started(&instance, 30 * SECOND);
    // Said again, it does not move the time.
    plugin.started(&instance, 35 * SECOND);
    assert_eq!(plugin.tick(40 * SECOND - 1), None);
    assert!(matches!(plugin.tick(40 * SECOND), Some(Do::End { .. })));
}

#[test]
fn a_plugin_that_does_not_say_hello_is_ended() {
    let mut plugin = Plugin::new("run");
    let instance = start(&mut plugin, 0);
    plugin.started(&instance, 0);

    assert_eq!(plugin.tick(10 * SECOND - 1), None);
    assert_eq!(plugin.tick(10 * SECOND), Some(Do::End { instance }));
}

#[test]
fn a_halt_that_is_not_answered_within_three_seconds_ends_the_plugin() {
    let (mut plugin, instance) = running();
    plugin.halt_sent(1, SECOND);
    plugin.halt_sent(2, 3 * SECOND);

    assert!(!matches!(plugin.tick(4 * SECOND - 1), Some(Do::End { .. })));
    assert_eq!(plugin.tick(4 * SECOND), Some(Do::End { instance }));
}

#[test]
fn a_halt_that_is_answered_ends_nothing() {
    let (mut plugin, _) = running();
    plugin.halt_sent(1, SECOND);
    plugin.halt_done(1, SECOND);

    assert!(!matches!(plugin.tick(5 * SECOND), Some(Do::End { .. })));
}

#[test]
fn a_plugin_that_keeps_ending_waits_longer_each_time() {
    let mut plugin = Plugin::new("run");
    let mut now = 0;
    let first = start(&mut plugin, now);
    assert!(plugin.ended(&first, now));
    start(&mut plugin, now);

    for wait in [1, 2, 4, 8, 16, 30, 30] {
        let instance = plugin.instance().unwrap().to_owned();
        assert!(plugin.ended(&instance, now));
        assert_eq!(plugin.tick(now + wait * SECOND - 1), None, "{wait} s");
        now += wait * SECOND;
        start(&mut plugin, now);
    }
}

#[test]
fn a_plugin_that_ends_through_no_fault_of_its_own_is_started_again_at_once() {
    let mut plugin = Plugin::new("run");
    let mut now = 0;
    for _ in 0..4 {
        let instance = start(&mut plugin, now);
        assert!(plugin.ended(&instance, now));
        now += 100 * SECOND;
    }
    let instance = start(&mut plugin, now);

    plugin.start_at_once();

    assert!(plugin.ended(&instance, now));
    start(&mut plugin, now);
}

#[test]
fn a_plugin_that_ran_a_minute_is_started_again_at_once() {
    let mut plugin = Plugin::new("run");
    for n in 0..4 {
        let instance = start(&mut plugin, n * 100 * SECOND);
        assert!(plugin.ended(&instance, n * 100 * SECOND));
    }
    let instance = start(&mut plugin, 500 * SECOND);
    assert!(plugin.hello(500 * SECOND));

    assert!(plugin.ended(&instance, 560 * SECOND));

    start(&mut plugin, 560 * SECOND);
}

#[test]
fn news_of_an_earlier_start_changes_nothing() {
    let mut plugin = Plugin::new("run");
    let first = start(&mut plugin, 0);
    assert!(plugin.ended(&first, 0));
    let second = start(&mut plugin, 0);
    assert!(plugin.hello(0));

    assert!(!plugin.ended(&first, SECOND));
    assert!(plugin.is_running());
    assert_eq!(plugin.instance(), Some(second.as_str()));
}

#[test]
fn a_launcher_that_is_silent_for_fifteen_seconds_hangs() {
    let mut launcher = Launcher::new(0);
    assert!(launcher.ask(0));
    assert!(!launcher.ask(5 * SECOND - 1));
    assert!(launcher.ask(5 * SECOND));
    launcher.answered(6 * SECOND);

    assert!(!launcher.hung(21 * SECOND - 1));
    assert!(launcher.hung(21 * SECOND));
    launcher.connected();
    assert!(launcher.hung(21 * SECOND), "a new connection is no answer");
    assert!(launcher.ask(21 * SECOND));
    launcher.answered(22 * SECOND);
    assert!(!launcher.hung(22 * SECOND));
}

#[test]
fn an_answer_to_an_older_halt_gives_the_newer_one_its_own_time() {
    let (mut plugin, instance) = running();
    plugin.halt_sent(1, SECOND);
    plugin.halt_sent(2, 2 * SECOND);
    plugin.halt_done(1, 3 * SECOND);
    // Neither an epoch that was never sent nor one that was answered counts.
    plugin.halt_done(3, 3 * SECOND);
    plugin.halt_done(1, 4 * SECOND);

    assert!(!matches!(plugin.tick(6 * SECOND - 1), Some(Do::End { .. })));
    assert_eq!(plugin.tick(6 * SECOND), Some(Do::End { instance }));
}

#[test]
fn time_the_core_did_not_watch_counts_against_nobody() {
    let (mut plugin, _) = running();
    plugin.halt_sent(1, SECOND);
    plugin.not_watched(20 * SECOND);
    assert!(!matches!(plugin.tick(21 * SECOND), Some(Do::End { .. })));

    let mut launcher = Launcher::new(0);
    launcher.not_watched(20 * SECOND);
    assert!(!launcher.hung(30 * SECOND));
}

#[test]
fn a_plugin_that_ran_a_minute_and_was_ended_is_started_again_at_once() {
    let mut plugin = Plugin::new("run");
    for n in 0..4 {
        let at = n * 100 * SECOND;
        let instance = start(&mut plugin, at);
        assert!(plugin.hello(at));
        // Its socket closes before the launcher says that it is gone.
        assert!(plugin.end().is_some());
        assert!(plugin.ended(&instance, at + 60 * SECOND));
    }
    start(&mut plugin, 360 * SECOND);
}
