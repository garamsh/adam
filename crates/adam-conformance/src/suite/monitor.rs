//! The suite of the kind `monitor`. What the program under test has to show is said in `suite::screen`.

use std::time::Duration;

use adam_contract::core::v1alpha1::{EndReason, Outcome as Ended};
use adam_contract::monitor::v1alpha1::{Format, Size, Values};
use prost::Message;

use crate::suite::screen::{Room, Seen, Stop, is};
use crate::suite::{Check, Failure, Outcome, Subject, connection, ensure};

/// Time in which a picture that must not come would have come.
const A_WHILE: Duration = Duration::from_millis(300);

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = connection::of_every_kind(|_| Ok(()));
    checks.extend([
        Check::new("it shows a picture, and another one after a change", shows),
        Check::new("a picture that is read is not drawn over", not_drawn_over),
        Check::new(
            "while no slot is free it leaves pictures out, and then shows the newest",
            leaves_out,
        ),
        Check::new("a new size comes with a new generation", new_size),
        Check::new(
            "the generation goes up when a person comes and when the person goes",
            person,
        ),
        Check::new("a halt does not stop the pictures", halted),
        Check::new("it takes no action", no_action),
    ]);
    checks
}

async fn shows(subject: Subject) -> Outcome {
    let mut room = Room::new(subject).await?;
    let values = Values::decode(room.monitor.values.clone())?;
    ensure(
        values.format() == Format::Xrgb8888,
        format!("it writes its pictures as {:?}", values.format()),
    )?;
    ensure(
        room.monitor.seen_on.is_empty(),
        "a monitor is seen on another",
    )?;
    let first = room.looks().await?;
    let before = room.color(&first)?;
    room.happens("paint")?;
    let second = room.looks_after(&first).await?;
    ensure(room.color(&second)? != before, "it shows the same color")?;
    ensure(
        second.event.generation == first.event.generation
            && second.event.happened_ns > first.event.happened_ns,
        "a change is not later, or is another generation",
    )
}

/// Lets it paint, and holds what it shows.
async fn painted(room: &mut Room) -> Result<Seen, Failure> {
    room.happens("paint")?;
    room.picture().await
}

async fn not_drawn_over(subject: Subject) -> Outcome {
    let mut room = Room::new(subject).await?;
    let held = room.looks().await?;
    let before = room.pixels(&held)?;
    for _ in 0..6 {
        let next = painted(&mut room).await?;
        ensure(
            (next.slot.pool, next.slot.slot) != (held.slot.pool, held.slot.slot),
            "it drew into the slot that is read",
        )?;
        room.free(&next);
    }
    ensure(
        room.pixels(&held)? == before,
        "the picture that is read changed",
    )
}

async fn leaves_out(subject: Subject) -> Outcome {
    let mut room = Room::new(subject).await?;
    let mut held = vec![room.looks().await?];
    while let Ok(next) = tokio::time::timeout(A_WHILE, painted(&mut room)).await {
        held.push(next?);
        ensure(held.len() <= 64, "it drew without a free slot")?;
    }
    // The last change was left out.
    let (Some(first), Some(last)) = (held.first(), held.last()) else {
        return Err(Failure("it has no slot".to_owned()));
    };
    let before = room.color(last)?;
    room.free(first);
    let next = room.picture().await?;
    ensure(
        next.event.sequence > last.event.sequence && room.color(&next)? != before,
        "it did not show what it had left out",
    )?;
    let another = tokio::time::timeout(A_WHILE, room.picture()).await;
    ensure(another.is_err(), "it drew without a free slot")
}

async fn new_size(subject: Subject) -> Outcome {
    let mut room = Room::new(subject).await?;
    let before = room.looks().await?;
    room.happens("size 800 600")?;
    let after = room.looks_after(&before).await?;
    let wanted = Size {
        width: 800,
        height: 600,
    };
    ensure(
        after.picture.size == Some(wanted),
        format!("the next picture has {:?}", after.picture.size),
    )?;
    room.pixels(&after)?;
    ensure(
        after.event.generation > before.event.generation,
        "the new size has the old generation",
    )
}

async fn person(subject: Subject) -> Outcome {
    let mut room = Room::new(subject).await?;
    let mut before = room.looks().await?;
    for line in ["person comes", "person goes"] {
        room.happens(line)?;
        let after = room.looks_after(&before).await?;
        ensure(
            after.event.generation > before.event.generation,
            format!("after `{line}` a picture has the old generation"),
        )?;
        before = after;
    }
    Ok(())
}

async fn halted(subject: Subject) -> Outcome {
    let mut room = Room::new(subject).await?;
    room.looks().await?;
    room.stops(Stop::Halt).await?;
    let before = room.looks().await?;
    room.happens("paint")?;
    room.looks_after(&before).await.map(|_| ())
}

async fn no_action(subject: Subject) -> Outcome {
    let mut room = Room::new(subject).await?;
    let monitor = room.monitor.clone();
    let end = room.does(&monitor, "open", &(), None).await?;
    is(&end, Ended::Failed, EndReason::Invalid)
}
