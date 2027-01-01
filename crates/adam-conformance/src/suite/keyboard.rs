//! The suite of the kind `keyboard`. What the program under test has to show is said in `suite::screen`.

use std::io;

use adam_contract::core::v1alpha1::{Device, End, EndReason, Outcome as Ended};
use adam_contract::keyboard::v1alpha1::{Entered, Key, Press, Release, State, Type, Values};
use adam_contract::plugin::v1alpha1::{CancelSending, core_to_plugin};
use prost::Message;

use crate::suite::bench::Bench;
use crate::suite::connection::{self, Trace};
use crate::suite::screen::{Room, Stop, came, is};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

/// KEY_LEFTCTRL.
const CONTROL: u32 = 29;

/// A text that is typed.
#[derive(Clone, Copy)]
struct Text;

impl Trace for Text {
    const KIND: &'static str = "keyboard";
    const ACTION: &'static str = "type";

    fn arguments(self, _: &Bench, _: &Device, name: &str) -> Vec<u8> {
        let text = name.to_owned();
        Type { text }.encode_to_vec()
    }

    fn is_there(self, bench: &Bench, name: &str) -> io::Result<bool> {
        Ok(text_in(&came(bench)?).contains(name))
    }
}

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = connection::checks(Text);
    checks.extend([
        Check::new("it says its monitor, its longest text and its state", says),
        Check::new("a text comes in whole, and another picture after it", types),
        Check::new("a key is held until it is released", holds),
        Check::new("a text that is too long is refused", too_long),
        Check::new(
            "a text from before a new size is refused when it names its picture",
            stale,
        ),
        Check::new("a cancel stops a text where it is", cancelled),
        Check::new("a halt stops a text where it is", |s| {
            stopped(s, Stop::Halt, EndReason::Halt)
        }),
        Check::new("a text whose brain is gone ends where it is", |s| {
            stopped(s, Stop::Release, EndReason::SenderGone)
        }),
        Check::new("a person who comes has it alone", person),
        Check::new("a halt lets every key go", |s| lets_go(s, Stop::Halt)),
        Check::new("every key goes up when the brain is gone", |s| {
            lets_go(s, Stop::Release)
        }),
        Check::new("every key goes up when the core is gone", |s| {
            lets_go(s, Stop::CoreGone)
        }),
    ]);
    checks
}

/// All text that came in.
fn text_in(came: &str) -> String {
    let parts = came.lines().filter_map(|line| line.strip_prefix("text "));
    parts
        .filter_map(|part| serde_json::from_str::<String>(part).ok())
        .collect()
}

async fn room(subject: Subject) -> Result<(Room, Device), Failure> {
    let room = Room::new(subject).await?;
    let keyboard = room.played.device("keyboard")?;
    Ok((room, keyboard))
}

fn longest(keyboard: &Device) -> Result<usize, Failure> {
    let values = Values::decode(keyboard.values.clone())?;
    Ok(usize::try_from(values.max_text_bytes)?)
}

async fn state(
    room: &Room,
    keyboard: &Device,
    is_so: impl Fn(&State) -> bool,
) -> Result<State, Failure> {
    loop {
        let event = room.event(keyboard, "state").await?;
        let state = State::decode(event.data)?;
        if is_so(&state) {
            return Ok(state);
        }
    }
}

async fn says(subject: Subject) -> Outcome {
    let (room, keyboard) = room(subject).await?;
    ensure(
        keyboard.seen_on == room.monitor.name,
        format!("it is seen on `{}`", keyboard.seen_on),
    )?;
    let longest = longest(&keyboard)?;
    ensure(
        longest >= 64,
        format!("its longest text has {longest} bytes"),
    )?;
    let first = state(&room, &keyboard, |_| true).await?;
    ensure(
        first.held.is_empty() && !first.person,
        format!("it begins as {first:?}"),
    )
}

async fn types(subject: Subject) -> Outcome {
    let (mut room, keyboard) = room(subject).await?;
    let seen = room.looks().await?;
    let text = "Hello, \"세상\"\n\t두 줄, €5".to_owned();
    let typed = Type { text: text.clone() };
    let end = room.does(&keyboard, "type", &typed, None).await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    let entered = Entered::decode(end.detail)?.text_bytes;
    ensure(
        usize::try_from(entered)? == text.len(),
        format!("it says that {entered} bytes were entered"),
    )?;
    room.hears("the text", |came| text_in(came) == text).await?;
    room.looks_after(&seen).await?;
    Ok(())
}

async fn holds(subject: Subject) -> Outcome {
    let (mut room, keyboard) = room(subject).await?;
    let press = Press {
        key: Some(Key {
            code: CONTROL,
            text: String::new(),
        }),
    };
    let end = room.does(&keyboard, "press", &press, None).await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    state(&room, &keyboard, |state| state.held == [CONTROL]).await?;
    let release = Release { code: CONTROL };
    let end = room.does(&keyboard, "release", &release, None).await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    state(&room, &keyboard, |state| state.held.is_empty()).await?;
    room.hears("the key", |came| came == "key 29 down\nkey 29 up\n")
        .await?;
    Ok(())
}

async fn too_long(subject: Subject) -> Outcome {
    let (mut room, keyboard) = room(subject).await?;
    let text = "a".repeat(longest(&keyboard)? + 1);
    let end = room.does(&keyboard, "type", &Type { text }, None).await?;
    is(&end, Ended::Failed, EndReason::Invalid)
}

async fn stale(subject: Subject) -> Outcome {
    let (mut room, keyboard) = room(subject).await?;
    let old = room.looks().await?;
    room.happens("size 800 600")?;
    room.looks_after(&old).await?;
    let text = |text: &str| Type {
        text: text.to_owned(),
    };
    let end = room
        .does(&keyboard, "type", &text("old"), Some(&old))
        .await?;
    is(&end, Ended::Failed, EndReason::Stale)?;
    let end = room.does(&keyboard, "type", &text("any"), None).await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    room.hears("the other text", |came| text_in(came) == "any")
        .await?;
    Ok(())
}

/// The longest text, of which a part has come in. Returns its key.
async fn typing(room: &mut Room, keyboard: &Device) -> Result<String, Failure> {
    let text = "0123456789abcdef".repeat(longest(keyboard)? / 16);
    let key = room.sends(keyboard, "type", &Type { text }, None);
    room.hears("a part of the text", |came| !text_in(came).is_empty())
        .await?;
    Ok(key)
}

/// It ended so, and says how much of the text came in.
async fn ended_where_it_was(room: &Room, end: Option<End>, reason: EndReason) -> Outcome {
    let end = end.ok_or("it was reported as not started")?;
    is(&end, Ended::Cancelled, reason)?;
    let entered = usize::try_from(Entered::decode(end.detail)?.text_bytes)?;
    let came = text_in(&came(&room.bench)?).len();
    ensure(
        entered == came,
        format!("it says that {entered} bytes were entered, of {came}"),
    )
}

async fn cancelled(subject: Subject) -> Outcome {
    let (mut room, keyboard) = room(subject).await?;
    let key = typing(&mut room, &keyboard).await?;
    let cancel = CancelSending {
        repeat_key: key.clone(),
        sending: 1,
        ..CancelSending::default()
    };
    room.played
        .tell(core_to_plugin::Message::CancelSending(cancel));
    let end = room.played.end_of(&key, 1).await?;
    ended_where_it_was(&room, end, EndReason::Cancel).await
}

async fn stopped(subject: Subject, how: Stop, reason: EndReason) -> Outcome {
    let (mut room, keyboard) = room(subject).await?;
    let key = typing(&mut room, &keyboard).await?;
    room.stops(how).await?;
    let end = room.played.end_of(&key, 1).await?;
    ended_where_it_was(&room, end, reason).await
}

async fn person(subject: Subject) -> Outcome {
    let (mut room, keyboard) = room(subject).await?;
    let key = typing(&mut room, &keyboard).await?;
    room.happens("person comes")?;
    let end = room.played.end_of(&key, 1).await?;
    ended_where_it_was(&room, end, EndReason::Taken).await?;
    state(&room, &keyboard, |state| state.person).await?;
    let text = || Type {
        text: "after".to_owned(),
    };
    let end = room.does(&keyboard, "type", &text(), None).await?;
    is(&end, Ended::Failed, EndReason::Taken)?;
    room.happens("person goes")?;
    state(&room, &keyboard, |state| !state.person).await?;
    let end = room.does(&keyboard, "type", &text(), None).await?;
    is(&end, Ended::Done, EndReason::Unspecified)
}

async fn lets_go(subject: Subject, how: Stop) -> Outcome {
    let (mut room, keyboard) = room(subject).await?;
    let press = Press {
        key: Some(Key {
            code: CONTROL,
            text: String::new(),
        }),
    };
    room.does(&keyboard, "press", &press, None).await?;
    room.hears("the key", |came| came == "key 29 down\n")
        .await?;
    room.stops(how).await?;
    room.hears("the key that goes up", |came| came.ends_with("key 29 up\n"))
        .await?;
    Ok(())
}
