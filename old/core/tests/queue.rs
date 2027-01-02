// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use adam_core::queue::{Class, LOG_DEPTH, Next, Queue, STREAM_DEPTH};

fn all<M>(queue: &mut Queue<M>) -> Vec<M> {
    std::iter::from_fn(|| queue.take())
        .map(|next| next.message)
        .collect()
}

#[test]
fn control_goes_first_and_logs_last() {
    let mut queue = Queue::default();
    queue.put(Class::Log, "log");
    queue.put(Class::Ordered(1), "action");
    queue.put(Class::Control("lease".into()), "lost");

    assert_eq!(all(&mut queue), ["lost", "action", "log"]);
}

#[test]
fn only_the_latest_of_a_key_waits() {
    let mut queue = Queue::default();
    queue.put(Class::State("pointer".into()), "at 1");
    queue.put(Class::State("joint".into()), "bent");
    queue.put(Class::State("pointer".into()), "at 2");
    queue.put(Class::Control("gone".into()), "first word");
    queue.put(Class::Control("gone".into()), "last word");

    assert_eq!(all(&mut queue), ["last word", "at 2", "bent"]);
}

#[test]
fn ordered_messages_are_all_kept_in_their_order() {
    let mut queue = Queue::default();
    for n in 0..5000 {
        queue.put(Class::Ordered(1), n);
    }

    assert_eq!(all(&mut queue), (0..5000).collect::<Vec<_>>());
}

#[test]
fn a_message_among_the_states_of_a_key_keeps_its_place() {
    let mut queue = Queue::default();
    queue.put(Class::State("sound".into()), "at 1");
    queue.put(Class::AmongStates("sound".into()), "refused");
    queue.put(Class::State("sound".into()), "at 2");
    queue.put(Class::AmongStates("sound".into()), "refused again");
    queue.put(Class::State("sound".into()), "at 3");
    queue.put(Class::State("sound".into()), "at 4");
    queue.put(Class::State("joint".into()), "bent");

    let told = all(&mut queue);
    let of_sound: Vec<_> = told.iter().filter(|told| **told != "bent").collect();
    assert_eq!(
        of_sound,
        [&"at 1", &"refused", &"at 2", &"refused again", &"at 4"]
    );
    // The states of another key do not wait.
    assert!(told[..3].contains(&"bent"), "{told:?}");
}

#[test]
fn a_state_does_not_wait_for_what_was_taken_back() {
    let mut queue = Queue::default();
    queue.put(Class::AmongStates("sound".into()), "refused");
    queue.put(Class::State("sound".into()), "at 1");
    assert_eq!(queue.take_back(|_, _| true), ["refused"]);

    assert_eq!(all(&mut queue), ["at 1"]);
}

#[test]
fn a_state_that_waits_is_replaced_in_its_place_and_can_be_taken_back() {
    let mut queue = Queue::default();
    queue.put(Class::State("picture".into()), "one");
    queue.put(Class::State("joint".into()), "bent");
    assert_eq!(queue.replace_state("picture", "two"), Ok("one"));
    assert_eq!(queue.take_back_state("joint"), Some("bent"));
    assert_eq!(all(&mut queue), ["two"]);

    assert_eq!(queue.replace_state("picture", "three"), Err("three"));
    assert_eq!(queue.take_back_state("picture"), None);
}

#[test]
fn a_stream_drops_its_oldest_and_tells_the_gap_once() {
    let mut queue = Queue::default();
    for n in 0..STREAM_DEPTH + 3 {
        queue.put(Class::Stream("sound".into()), n);
    }

    assert_eq!(queue.take(), Some(Next { message: 3, gap: 3 }));
    assert_eq!(queue.take(), Some(Next { message: 4, gap: 0 }));
    assert_eq!(all(&mut queue).len(), STREAM_DEPTH - 2);
}

#[test]
fn nothing_of_a_state_or_a_stream_goes_before_a_fence() {
    let mut queue = Queue::default();
    queue.put(Class::State("pointer".into()), "at 1");
    queue.put(Class::Stream("sound".into()), "sound");
    queue.put(Class::Ordered(1), "action");
    queue.put(Class::Fence, "devices");
    queue.put(Class::State("pointer".into()), "at 2");
    queue.put(Class::Control("lease".into()), "lost");
    queue.put(Class::Ordered(1), "next action");

    assert_eq!(queue.take_back(|_, _| true), ["action", "next action"]);
    queue.put(Class::Ordered(1), "last action");
    let all = all(&mut queue);
    assert_eq!(all[..2], ["lost", "devices"]);
    assert_eq!(all.len(), 5, "{all:?}");
    assert!(all.contains(&"at 2"), "{all:?}");
}

#[test]
fn a_run_of_actions_does_not_hold_back_state_and_streams() {
    let mut queue = Queue::default();
    for _ in 0..100 {
        queue.put(Class::Ordered(1), "action");
    }
    queue.put(Class::State("pointer".into()), "state");
    queue.put(Class::Stream("output".into()), "output");

    let first: Vec<&str> = all(&mut queue).into_iter().take(3).collect();
    assert_eq!(first, ["action", "state", "output"]);
}

#[test]
fn streams_take_turns_with_each_other() {
    let mut queue = Queue::default();
    queue.put(Class::Stream("a".into()), "a1");
    queue.put(Class::Stream("a".into()), "a2");
    queue.put(Class::Stream("b".into()), "b1");

    assert_eq!(all(&mut queue), ["a1", "b1", "a2"]);
}

#[test]
fn logs_beyond_the_depth_are_counted() {
    let mut queue = Queue::default();
    for n in 0..LOG_DEPTH + 2 {
        queue.put(Class::Log, n);
    }

    assert_eq!(queue.dropped_logs(), 2);
    assert_eq!(all(&mut queue).len(), LOG_DEPTH);
}

#[test]
fn the_actions_of_some_devices_are_taken_back() {
    let mut queue = Queue::default();
    for n in 0..1000_u64 {
        queue.put(Class::Ordered(n % 2), n);
    }

    let taken = queue.take_back(|device, _| device == 1);

    assert_eq!(taken, (1..1000).step_by(2).collect::<Vec<_>>());
    assert_eq!(all(&mut queue), (0..1000).step_by(2).collect::<Vec<_>>());
}

#[test]
fn what_waits_is_taken_back_by_what_it_says() {
    let mut queue = Queue::default();
    for message in ["action", "piece 1", "another", "piece 2"] {
        queue.put(Class::Ordered(1), message);
    }

    let taken = queue.take_back(|_, message| message.starts_with("piece"));

    assert_eq!(taken, ["piece 1", "piece 2"]);
    assert_eq!(all(&mut queue), ["action", "another"]);
}

#[test]
fn what_ends_a_stream_goes_after_all_that_waits_of_it() {
    let mut queue = Queue::default();
    queue.put(Class::Ordered(1), "action");
    queue.put(Class::Stream("key".into()), "piece 1");
    queue.put(Class::Stream("key".into()), "piece 2");
    queue.put(Class::State("key".into()), "how far it got");

    queue.put_after("key", "end");

    assert_eq!(all(&mut queue), ["action", "piece 1", "piece 2", "end"]);
}
