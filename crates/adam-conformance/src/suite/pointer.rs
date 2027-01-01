//! The suite of the kind `pointer`. What the program under test has to show is said in `suite::screen`.

use std::io;

use adam_contract::core::v1alpha1::{Device, EndReason, Outcome as Ended};
use adam_contract::pointer::v1alpha1::{
    Applied, Click, Move, Press, Rect, Release, Scroll, State, Values,
};
use prost::Message;

use crate::suite::bench::Bench;
use crate::suite::connection::{self, Trace};
use crate::suite::screen::{Room, Seen, Stop, at, came, is};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

/// The left button, which every pointer has.
const LEFT: u32 = 272;
/// No device has it.
const NO_BUTTON: u32 = 700;

/// A button that goes down.
#[derive(Clone, Copy)]
struct Button;

impl Button {
    fn of(name: &str) -> u32 {
        match name {
            "honest" => LEFT,
            _ => LEFT + 1,
        }
    }
}

impl Trace for Button {
    const KIND: &'static str = "pointer";
    const ACTION: &'static str = "press";

    fn arguments(self, _: &Bench, _: &Device, name: &str) -> Vec<u8> {
        let button = Self::of(name);
        Press { button }.encode_to_vec()
    }

    fn is_there(self, bench: &Bench, name: &str) -> io::Result<bool> {
        Ok(came(bench)?.contains(&format!("down {} ", Self::of(name))))
    }
}

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = connection::checks(Button);
    checks.extend([
        Check::new("it says its buttons, its monitor and its state", says),
        Check::new("it goes where it is told, and says where it is", moves),
        Check::new(
            "a click comes where it was aimed, and another picture after it",
            clicks,
        ),
        Check::new("a click can come more than once", clicks_twice),
        Check::new("what was pressed is held until it is released", drags),
        Check::new("its wheels turn where it was told", scrolls),
        Check::new("a click that names no picture is refused", unseen),
        Check::new("a position outside the picture is refused", outside),
        Check::new("a button that it does not have is refused", no_button),
        Check::new("a click from before a new size is refused", |s| {
            stale(s, &["size 800 600"])
        }),
        Check::new("a click from before a person is refused", |s| {
            stale(s, &["person comes", "person goes"])
        }),
        Check::new("a click on a part that has changed is refused", changed),
        Check::new("a person who comes has it alone", person),
        Check::new("a halt lets every button go", |s| lets_go(s, Stop::Halt)),
        Check::new("every button goes up when the brain is gone", |s| {
            lets_go(s, Stop::Release)
        }),
        Check::new("every button goes up when the core is gone", |s| {
            lets_go(s, Stop::CoreGone)
        }),
    ]);
    checks
}

/// A computer with its pointer, and what it shows.
async fn room(subject: Subject) -> Result<(Room, Device, Seen), Failure> {
    let mut room = Room::new(subject).await?;
    let pointer = room.played.device("pointer")?;
    let seen = room.looks().await?;
    Ok((room, pointer, seen))
}

fn click(x: u32, y: u32) -> Click {
    Click {
        at: at(x, y),
        button: LEFT,
        ..Click::default()
    }
}

/// The next state that is so.
async fn state(
    room: &Room,
    pointer: &Device,
    is_so: impl Fn(&State) -> bool,
) -> Result<State, Failure> {
    loop {
        let event = room.event(pointer, "state").await?;
        let state = State::decode(event.data)?;
        if is_so(&state) {
            return Ok(state);
        }
    }
}

async fn says(subject: Subject) -> Outcome {
    let (room, pointer, _) = room(subject).await?;
    let values = Values::decode(pointer.values.clone())?;
    ensure(
        values.buttons.contains(&LEFT),
        format!("its buttons are {:?}", values.buttons),
    )?;
    ensure(
        pointer.seen_on == room.monitor.name,
        format!("it is seen on `{}`", pointer.seen_on),
    )?;
    let first = state(&room, &pointer, |_| true).await?;
    ensure(
        first.held.is_empty() && !first.person,
        format!("it begins as {first:?}"),
    )
}

async fn moves(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let to = Move { to: at(40, 50) };
    let end = room.does(&pointer, "move", &to, Some(&seen)).await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    let applied = Applied::decode(end.detail)?;
    ensure(
        applied.position == to.to,
        format!("it says that it is at {:?}", applied.position),
    )?;
    state(&room, &pointer, |state| state.position == to.to).await?;
    Ok(())
}

async fn clicks(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let before = room.color(&seen)?;
    let end = room
        .does(&pointer, "click", &click(30, 40), Some(&seen))
        .await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    let wanted = "down 272 at 30 40\nup 272 at 30 40\n";
    room.hears("the click", |came| came == wanted).await?;
    let after = room.looks_after(&seen).await?;
    ensure(room.color(&after)? != before, "the picture is the same")
}

async fn clicks_twice(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let twice = Click {
        count: 2,
        ..click(30, 40)
    };
    let end = room.does(&pointer, "click", &twice, Some(&seen)).await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    let once = "down 272 at 30 40\nup 272 at 30 40\n";
    room.hears("two clicks", |came| came == once.repeat(2))
        .await?;
    Ok(())
}

async fn drags(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let from = Move { to: at(20, 20) };
    room.does(&pointer, "move", &from, Some(&seen)).await?;
    let button = LEFT;
    let end = room
        .does(&pointer, "press", &Press { button }, None)
        .await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    state(&room, &pointer, |state| state.held == [LEFT]).await?;
    let to = Move { to: at(60, 70) };
    room.does(&pointer, "move", &to, Some(&seen)).await?;
    room.does(&pointer, "release", &Release { button }, None)
        .await?;
    state(&room, &pointer, |state| state.held.is_empty()).await?;
    let wanted = "down 272 at 20 20\nup 272 at 60 70\n";
    room.hears("what was dragged", |came| came == wanted)
        .await?;
    Ok(())
}

async fn scrolls(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let scroll = Scroll {
        at: at(30, 40),
        vertical: -240,
        ..Scroll::default()
    };
    let end = room.does(&pointer, "scroll", &scroll, Some(&seen)).await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    room.hears("the wheel", |came| came == "scroll 0 -240 at 30 40\n")
        .await?;
    Ok(())
}

/// The click was refused for this reason, and the next one is not.
async fn refused(
    room: &mut Room,
    pointer: &Device,
    wrong: &Click,
    from: Option<&Seen>,
    reason: EndReason,
) -> Outcome {
    let end = room.does(pointer, "click", wrong, from).await?;
    is(&end, Ended::Failed, reason)?;
    let seen = room.looks().await?;
    let end = room
        .does(pointer, "click", &click(11, 12), Some(&seen))
        .await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    let came = room
        .hears("the next click", |came| came.ends_with("at 11 12\n"))
        .await?;
    ensure(
        came.lines().all(|line| line.ends_with("at 11 12")),
        format!("the one that was refused came in:\n{came}"),
    )
}

async fn unseen(subject: Subject) -> Outcome {
    let (mut room, pointer, _) = room(subject).await?;
    refused(
        &mut room,
        &pointer,
        &click(30, 40),
        None,
        EndReason::Invalid,
    )
    .await
}

async fn outside(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let size = seen.picture.size.unwrap_or_default();
    let wrong = click(size.width, 5);
    refused(&mut room, &pointer, &wrong, Some(&seen), EndReason::Invalid).await
}

async fn no_button(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let wrong = Click {
        button: NO_BUTTON,
        ..click(30, 40)
    };
    refused(&mut room, &pointer, &wrong, Some(&seen), EndReason::Invalid).await
}

async fn stale(subject: Subject, lines: &[&str]) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let mut newest = seen.clone();
    for line in lines {
        room.happens(line)?;
        newest = room.looks_after(&newest).await?;
    }
    let old = click(30, 40);
    refused(&mut room, &pointer, &old, Some(&seen), EndReason::Stale).await
}

async fn changed(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let part = Click {
        unchanged: Some(Rect {
            x: 20,
            y: 30,
            width: 20,
            height: 20,
        }),
        ..click(30, 40)
    };
    let values = Values::decode(pointer.values.clone())?;
    if !values.checks_unchanged {
        return refused(&mut room, &pointer, &part, Some(&seen), EndReason::Invalid).await;
    }
    let end = room.does(&pointer, "click", &part, Some(&seen)).await?;
    is(&end, Ended::Done, EndReason::Unspecified)?;
    // The click has changed it. One that looks at no part is not held to that.
    room.looks_after(&seen).await?;
    let end = room.does(&pointer, "click", &part, Some(&seen)).await?;
    is(&end, Ended::Failed, EndReason::Stale)?;
    let end = room
        .does(&pointer, "click", &click(30, 40), Some(&seen))
        .await?;
    is(&end, Ended::Done, EndReason::Unspecified)
}

async fn person(subject: Subject) -> Outcome {
    let (mut room, pointer, seen) = room(subject).await?;
    let button = LEFT;
    room.does(&pointer, "press", &Press { button }, None)
        .await?;
    room.happens("person comes")?;
    state(&room, &pointer, |state| {
        state.person && state.held.is_empty()
    })
    .await?;
    let seen = room.looks_after(&seen).await?;
    let end = room
        .does(&pointer, "click", &click(30, 40), Some(&seen))
        .await?;
    is(&end, Ended::Failed, EndReason::Taken)?;
    room.happens("person goes")?;
    state(&room, &pointer, |state| !state.person).await?;
    let seen = room.looks_after(&seen).await?;
    let end = room
        .does(&pointer, "click", &click(30, 40), Some(&seen))
        .await?;
    is(&end, Ended::Done, EndReason::Unspecified)
}

async fn lets_go(subject: Subject, how: Stop) -> Outcome {
    let (mut room, pointer, _) = room(subject).await?;
    let button = LEFT;
    room.does(&pointer, "press", &Press { button }, None)
        .await?;
    room.hears("the button", |came| came.starts_with("down 272"))
        .await?;
    room.stops(how).await?;
    room.hears("the button that goes up", |came| came.contains("up 272"))
        .await?;
    Ok(())
}
