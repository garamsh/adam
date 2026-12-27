//! What a core does with a unit and its actions while they are open.

use std::time::Duration;

use adam_contract::core::v1alpha1::{DeviceLimits, EndReason, Outcome as Ended};
use adam_contract::plugin::v1alpha1::{
    NotStarted, Refusal, Role, Running, UnitReach, action_report::Report, action_state::State,
    core_to_plugin::Message as FromCore, open_answer::Answer, plugin_to_core::Message as ToCore,
};

use crate::suite::body::{COMMAND, DESK, Place};
use crate::suite::core::{done, is};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

const MARK: &str = "the-mark-of-the-desk";

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new(
            "a unit gets no new action before it has answered for the open ones",
            asked_first,
        ),
        Check::new(
            "`not started` reported of what was heard to run is uncertain",
            forgotten,
        ),
        Check::new("a number is not given out twice", new_numbers),
        Check::new(
            "an action not answered for within 30 s ends uncertain",
            no_answer,
        ),
        Check::new("a unit without a mark is asked for no old action", no_mark),
        Check::new("a unit that is out of reach gets no action", out_of_reach),
        Check::new(
            "no more actions are open on a device than it allows",
            most_open,
        ),
    ]
}

async fn asked_first(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let (_, _, old) = place.sent().await?;
    place.restart().await?;
    let (desk, asked) = place.desk().await?;
    ensure(asked.len() == 1, format!("it asks for {asked:?}"))?;
    let mind = place.mind().await?;
    let device = place.device_again(&mind).await?;
    let key = mind.key("b");
    let answer = mind.send(mind.action(&device, &key, "true")).await?;
    ensure(
        answer == Err(Refusal::Away),
        format!("while the unit is asked: {answer:?}"),
    )?;
    desk.answer(&old, 1, Answer::Running(Running::default()));
    let device = place.usable(&mind).await?;
    mind.sends(mind.action(&device, &key, "true")).await?;
    let first = desk.act().await?.envelope.unwrap_or_default().repeat_key;
    ensure(first == key, format!("the connection got {first}"))
}

async fn forgotten(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    desk.report(&key, 1, Report::Running(Running::default()));
    mind.told_state(&key, |state| matches!(state, State::Running(_)))
        .await?;
    desk.report(&key, 1, Report::NotStarted(NotStarted {}));
    is(
        &mind.end_of(&key).await?,
        Ended::Uncertain,
        EndReason::MemoryLost,
    )
}

async fn new_numbers(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let desk = place.side(DESK).await?;
    desk.greet(Role::Connection, place.kinds.values().cloned().collect())
        .await?;
    let mut given = Vec::new();
    let mut old = None;
    let mind = place.mind().await?;
    for _ in 0..2 {
        desk.offer(place.command(), MARK);
        let numbers = desk
            .registered()
            .await?
            .map_err(|refusal| Failure(format!("the unit was refused: {refusal:?}")))?;
        desk.asked().await?;
        ensure(
            numbers.iter().all(|number| !given.contains(number)),
            format!("{numbers:?} after {given:?}"),
        )?;
        given.extend(numbers);
        if old.is_none() {
            old = Some(place.device_again(&mind).await?);
        }
    }
    let old = old.ok_or("there was no device")?;
    let answer = mind.send(mind.action(&old, &mind.key("a"), "true")).await?;
    ensure(
        answer == Err(Refusal::Gone),
        format!("an action to the old number: {answer:?}"),
    )
}

async fn no_answer(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    place.lose(&desk);
    let (_desk, asked) = place.desk().await?;
    ensure(asked.len() == 1, format!("it asks for {asked:?}"))?;
    // It may take nearly all of its time.
    tokio::time::sleep(Duration::from_secs(28)).await;
    let early = mind
        .side
        .mail
        .take(|message| matches!(&message.message, Some(FromCore::ActionEnd(_))).then_some(()));
    ensure(early.is_none(), "it gave up before 30 s")?;
    is(
        &mind.end_of(&key).await?,
        Ended::Uncertain,
        EndReason::NoAnswer,
    )?;
    let device = place.usable(&mind).await?;
    mind.sends(mind.action(&device, &mind.key("b"), "true"))
        .await?;
    Ok(())
}

async fn no_mark(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent_with("").await?;
    place.lose(&desk);
    let (_desk, asked) = place.desk_with("").await?;
    ensure(asked.is_empty(), format!("it asks for {asked:?}"))?;
    is(
        &mind.end_of(&key).await?,
        Ended::Uncertain,
        EndReason::NoLookup,
    )
}

async fn out_of_reach(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (desk, _) = place.desk().await?;
    let mind = place.mind().await?;
    let device = mind.device(COMMAND).await?;
    let reach = |reachable| {
        desk.tell(ToCore::UnitReach(UnitReach {
            unit: DESK.to_owned(),
            reachable,
        }));
    };
    reach(false);
    mind.side
        .hears("a device that is away", |message| match message {
            FromCore::DeviceList(list) => list
                .devices
                .iter()
                .any(|d| d.name == COMMAND && !d.reachable)
                .then_some(()),
            _ => None,
        })
        .await?;
    let key = mind.key("a");
    let answer = mind.send(mind.action(&device, &key, "true")).await?;
    ensure(
        answer == Err(Refusal::Away),
        format!("while it is away: {answer:?}"),
    )?;
    reach(true);
    let device = place.usable(&mind).await?;
    mind.sends(mind.action(&device, &key, "true")).await?;
    Ok(())
}

async fn most_open(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let desk = place.side(DESK).await?;
    desk.greet(Role::Connection, place.kinds.values().cloned().collect())
        .await?;
    let mut offer = place.command();
    for device in &mut offer {
        device.limits = Some(DeviceLimits {
            max_open_actions: 1,
            ..DeviceLimits::default()
        });
    }
    desk.offer(offer, MARK);
    ensure(desk.registered().await?.is_ok(), "the unit was refused")?;
    let mind = place.mind().await?;
    let device = mind.device(COMMAND).await?;
    let first = mind.key("a");
    mind.sends(mind.action(&device, &first, "true")).await?;
    let answer = mind
        .send(mind.action(&device, &mind.key("b"), "true"))
        .await?;
    ensure(
        answer == Err(Refusal::TooManyOpen),
        format!("a second open action: {answer:?}"),
    )?;
    desk.report(&first, 1, Report::Ended(done()));
    mind.end_of(&first).await?;
    mind.sends(mind.action(&device, &mind.key("c"), "true"))
        .await?;
    Ok(())
}
