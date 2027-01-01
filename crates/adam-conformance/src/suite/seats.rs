//! What a core does with the seats of a spec, and when a seat goes to another brain.

use std::time::Duration;

use adam_contract::body::v1alpha1::{
    Brain, HostConnection, KindPackage, Plugin, Route, Seat, Spec, plugin::Role as SpecRole,
};
use adam_contract::core::v1alpha1::{
    Device, End, EndReason, Outcome as Ended, StreamEvent, UnconfirmedStop,
};
use adam_contract::plugin::v1alpha1::{
    CancelAction, CoreToPlugin, HaltDone, HaltToCore, OutputPiece, Reach, Reached, Refusal,
    Release, Running, SendPiece, StreamPiece, action_report::Report,
    core_to_plugin::Message as FromCore, halt_to_core, halt_to_plugin, open_answer::Answer,
    plugin_to_core::Message as ToCore,
};
use adam_contract::text::v1alpha1::Say;
use adam_sdk::session::{Event, Session};
use prost::Message;

use crate::fake::{FakeError, forgetful};
use crate::suite::attach::{self, Held};
use crate::suite::body::{ARM as PACKAGE, BRAIN, DESK, Mind, Place, Side};
use crate::suite::core::{done, is};
use crate::suite::outputs::{Flow, cancelled, step};
use crate::suite::pools::{Screen, Shown};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

const FAST: &str = "fast";
const DEEP: &str = "deep";
/// The second brain.
const OTHER: &str = "other";
/// How much a speaker of the host plays of a sound.
const HEARD: u64 = 40;

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new(
            "a seat goes to another brain, and what flowed from it is cut off",
            goes_over,
        ),
        Check::new(
            "a sound that had come whole is cut off when its seat goes",
            whole_is_cut,
        ),
        Check::new(
            "a brain gets a device only when the one before it was let go",
            let_go_first,
        ),
        Check::new(
            "a device whose output was not stopped waits for its end",
            flows_on,
        ),
        Check::new(
            "a device that is registered again waits for the output that was not stopped",
            flows_on_in_another_number,
        ),
        Check::new(
            "a connection that comes back and says that an output runs keeps its device from another brain",
            flows_on_after_a_start,
        ),
        Check::new(
            "a brain that gets a seat hears the state of its devices",
            state_comes,
        ),
        Check::new(
            "a seat takes a connection of the host with it, which stays attached",
            attached_stays,
        ),
        Check::new("what the host hears goes with its seat", host_goes),
        Check::new(
            "a command that runs when its seat goes is still of the brain that sent it",
            runs_on,
        ),
        Check::new("a seat that stays is not touched", stays),
        Check::new(
            "a brain that gets a seat gets pictures while the one before still reads one",
            pictures_go_over,
        ),
    ]
}

/// The spec of the suite with a second brain, and these two seats. The desk is of the seat `fast`.
fn seated(place: &Place, [fast, deep]: [&str; 2]) -> Result<Spec, Failure> {
    let mut spec = place.spec()?;
    spec.kinds = vec![KindPackage {
        package: PACKAGE.to_vec().into(),
    }];
    let program = spec.plugins.first().and_then(|p| p.program.clone());
    spec.plugins.push(Plugin {
        name: OTHER.to_owned(),
        program,
        role: Some(SpecRole::Brain(Brain::default())),
        ..Plugin::default()
    });
    let seat = |name: &str, brain: &str| Seat {
        name: name.to_owned(),
        brain: brain.to_owned(),
    };
    spec.seats = vec![seat(FAST, fast), seat(DEEP, deep)];
    spec.routes = vec![to_seat(DESK, FAST)];
    Ok(spec)
}

fn to_seat(connection: &str, seat: &str) -> Route {
    Route {
        connection: connection.to_owned(),
        seat: seat.to_owned(),
        ..Route::default()
    }
}

async fn change(place: &Place, spec: &Spec) -> Outcome {
    let revision = place.status().await?.revision;
    place.configure(spec.encode_to_vec(), revision).await?;
    Ok(())
}

fn release_in(message: &halt_to_plugin::Message) -> Option<Release> {
    match message {
        halt_to_plugin::Message::Release(release) => Some(release.clone()),
        _ => None,
    }
}

/// The connection is told to stop these devices.
async fn released(side: &Side) -> Result<Release, Failure> {
    side.halts
        .wait("a Release", |came| release_in(came.message.as_ref()?))
        .await
}

fn not_released(side: &Side) -> Outcome {
    let release = side.halts.take(|came| release_in(came.message.as_ref()?));
    ensure(release.is_none(), format!("it got {release:?}"))
}

/// The device, as a list has it that says this of it.
async fn told(mind: &Mind, before: &Device, reachable: bool) -> Result<Device, Failure> {
    let what = format!("{} with another epoch, reachable: {reachable}", before.name);
    mind.side
        .hears(&what, |message| match message {
            FromCore::DeviceList(list) => list
                .devices
                .iter()
                .find(|now| {
                    now.name == before.name
                        && now.number == before.number
                        && now.epoch > before.epoch
                        && now.reachable == reachable
                })
                .cloned(),
            _ => None,
        })
        .await
}

/// A brain with both seats, whose `follow` flows, and a second brain without a seat.
async fn two_brains(subject: Subject) -> Result<(Flow, Mind), Failure> {
    let flow = Flow::open(subject).await?;
    // The desk had its route to the brain itself. It is the same brain, so nothing goes over.
    change(&flow.place, &seated(&flow.place, [BRAIN, BRAIN])?).await?;
    let other = flow.place.mind_of(OTHER).await?;
    not_released(&flow.desk)?;
    flow.send(0, 5, false);
    flow.takes(0, 5, false).await?;
    Ok((flow, other))
}

async fn goes_over(subject: Subject) -> Outcome {
    let (flow, other) = two_brains(subject).await?;
    let spec = seated(&flow.place, [OTHER, BRAIN])?;
    change(&flow.place, &spec).await?;
    let release = released(&flow.desk).await?;
    ensure(
        release.device_numbers == [flow.device.number]
            && release.epoch > flow.device.epoch
            && release.handed_over,
        format!("it is {release:?}"),
    )?;
    // The brain before hears where its output ended, though it does not have the device any more.
    flow.ends(cancelled(EndReason::SenderGone, 4)).await?;
    let device = told(&other, &flow.device, true).await?;
    ensure(
        device.epoch == release.epoch,
        format!("the brain got {device:?}"),
    )?;
    let late = flow
        .mind
        .action_of(&device, &flow.mind.key("late"), "follow", &step());
    let answer = flow.mind.send(late).await?;
    ensure(
        answer == Err(Refusal::NotHeld),
        format!("the brain before is told {answer:?}"),
    )?;
    // The same start of the connection takes the actions of the other brain.
    let key = other.key("a");
    other
        .sends(other.action_of(&device, &key, "follow", &step()))
        .await?;
    let act = flow.desk.act().await?.envelope.unwrap_or_default();
    ensure(act.repeat_key == key, "another action came")
}

async fn let_go_first(subject: Subject) -> Outcome {
    let (flow, other) = two_brains(subject).await?;
    flow.desk.holds_its_answers();
    let spec = seated(&flow.place, [OTHER, BRAIN])?;
    change(&flow.place, &spec).await?;
    let release = released(&flow.desk).await?;
    let device = told(&other, &flow.device, false).await?;
    let early = other.action_of(&device, &other.key("early"), "follow", &step());
    let answer = other.send(early).await?;
    ensure(
        answer == Err(Refusal::Away),
        format!("before the connection answered it is told {answer:?}"),
    )?;
    flow.desk.tell_halt(HaltToCore {
        message: Some(halt_to_core::Message::HaltDone(HaltDone {
            epoch: release.epoch,
            ..HaltDone::default()
        })),
    });
    let device = told(&other, &flow.device, true).await?;
    other
        .sends(other.action_of(&device, &other.key("a"), "follow", &step()))
        .await?;
    Ok(())
}

/// The answer of a connection that could not stop the output.
fn not_stopped(flow: &Flow, release: &Release) -> HaltToCore {
    HaltToCore {
        message: Some(halt_to_core::Message::HaltDone(HaltDone {
            epoch: release.epoch,
            unconfirmed: vec![UnconfirmedStop {
                repeat_key: flow.key.clone(),
                reason: "it is out of reach".to_owned(),
            }],
            more_unconfirmed: false,
        })),
    }
}

/// The connection answers in time, and says that it could not stop the output.
async fn flows_on(subject: Subject) -> Outcome {
    let (flow, other) = two_brains(subject).await?;
    flow.desk.holds_its_answers();
    let spec = seated(&flow.place, [OTHER, BRAIN])?;
    change(&flow.place, &spec).await?;
    let release = released(&flow.desk).await?;
    let device = told(&other, &flow.device, false).await?;
    flow.desk.tell_halt(not_stopped(&flow, &release));
    let opens = told(&other, &flow.device, true);
    let opened = tokio::time::timeout(Duration::from_millis(300), opens).await;
    ensure(opened.is_err(), "the other brain can use the device")?;
    let early = other.action_of(&device, &other.key("early"), "follow", &step());
    let answer = other.send(early).await?;
    ensure(
        answer == Err(Refusal::Away),
        format!("while the output of the brain before flows it is told {answer:?}"),
    )?;
    flow.ends(cancelled(EndReason::SenderGone, 4)).await?;
    let device = told(&other, &flow.device, true).await?;
    other
        .sends(other.action_of(&device, &other.key("a"), "follow", &step()))
        .await?;
    Ok(())
}

async fn flows_on_in_another_number(subject: Subject) -> Outcome {
    let (flow, other) = two_brains(subject).await?;
    flow.desk.holds_its_answers();
    change(&flow.place, &seated(&flow.place, [OTHER, BRAIN])?).await?;
    let release = released(&flow.desk).await?;
    flow.desk.tell_halt(not_stopped(&flow, &release));
    flow.arm_again().await?;
    waits_for_its_end(&flow, &other).await
}

async fn flows_on_after_a_start(subject: Subject) -> Outcome {
    let (mut flow, other) = two_brains(subject).await?;
    flow.desk.holds_its_answers();
    change(&flow.place, &seated(&flow.place, [OTHER, BRAIN])?).await?;
    released(&flow.desk).await?;
    flow.desk_again().await?;
    waits_for_its_end(&flow, &other).await
}

/// The connection says that the output still runs. The other brain cannot use the device before it ends.
async fn waits_for_its_end(flow: &Flow, other: &Mind) -> Outcome {
    let runs = Answer::Running(Running::default());
    flow.desk.answer(&flow.key, 1, runs);
    let opens = other.device_after(&flow.device);
    let opened = tokio::time::timeout(Duration::from_millis(300), opens).await;
    ensure(opened.is_err(), "the other brain can use the device")?;
    flow.ends(cancelled(EndReason::SenderGone, 4)).await?;
    let device = other.device_after(&flow.device).await?;
    let action = other.action_of(&device, &other.key("a"), "follow", &step());
    other.sends(action).await?;
    Ok(())
}

async fn state_comes(subject: Subject) -> Outcome {
    let (flow, other) = two_brains(subject).await?;
    let event = StreamEvent {
        device_number: flow.device.number,
        stream: "position".to_owned(),
        data: vec![8, 42].into(),
        ..StreamEvent::default()
    };
    flow.desk.tell(ToCore::StreamPiece(StreamPiece {
        event: Some(event.clone()),
    }));
    let position = |message: &FromCore| match message {
        FromCore::StreamEvent(told) if told.stream == event.stream => Some(told.data.clone()),
        _ => None,
    };
    flow.mind.side.hears("the position", position).await?;
    let spec = seated(&flow.place, [OTHER, BRAIN])?;
    change(&flow.place, &spec).await?;
    // The list that names the device comes first.
    let list_or_position = |message: &CoreToPlugin| match message.message.as_ref()? {
        FromCore::DeviceList(list) if !list.devices.is_empty() => Some(None),
        message => position(message).map(Some),
    };
    let first = other
        .side
        .mail
        .wait("the devices and the last position", list_or_position)
        .await?;
    ensure(
        first.is_none(),
        "the position came before the list that names its device",
    )?;
    let data = other.side.hears("the last position", position).await?;
    ensure(data == event.data, format!("it is {data:?}"))
}

async fn pictures_go_over(subject: Subject) -> Outcome {
    let mut screen = Screen::open(subject).await?;
    change(&screen.place, &seated(&screen.place, [BRAIN, BRAIN])?).await?;
    let other = screen.place.mind_of(OTHER).await?;
    screen.draws(1)?;
    let read = Shown::to(&screen.mind).await?;
    change(&screen.place, &seated(&screen.place, [OTHER, BRAIN])?).await?;
    screen.draws(2)?;
    let mut last = 0;
    for number in 3..=6 {
        let shown = Shown::to(&other).await?;
        ensure(
            shown.sequence > last,
            format!("it got the picture {} after {last}", shown.sequence),
        )?;
        last = shown.sequence;
        shown.holds(&other)?;
        shown.returned(&other);
        screen.draws_soon(number).await?;
    }
    read.holds(&screen.mind)
}

/// Of the host, whose session looks at what comes as in every connection.
async fn whole_is_cut(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let with_call = |brains| {
        let mut spec = seated(&place, brains)?;
        spec.plugins.retain(|plugin| plugin.name != DESK);
        spec.host_connections = vec![call()];
        spec.routes = vec![to_seat(attach::CALL, FAST)];
        Ok::<_, Failure>(spec)
    };
    place.configures(&with_call([BRAIN, BRAIN])?).await?;
    tokio::spawn(plays_forty(Held::session(&place).await?));
    let (mind, other) = (place.mind().await?, place.mind_of(OTHER).await?);
    let speaker = mind.device(attach::SPEAKER).await?;
    let key = whole_play(&mind, &speaker).await?;
    change(&place, &with_call([OTHER, BRAIN])?).await?;
    let end = mind.end_of(&key).await?;
    is(&end, Ended::Cancelled, EndReason::SenderGone)?;
    ensure(
        end.position == Some(HEARD),
        format!("it ended at {:?}", end.position),
    )?;
    // The same attachment plays for the other brain.
    let speaker = told(&other, &speaker, true).await?;
    whole_play(&other, &speaker).await.map(drop)
}

/// Sends a sound with its last piece, and waits until the host has played what it plays of it.
async fn whole_play(mind: &Mind, speaker: &Device) -> Result<String, Failure> {
    let key = mind.key("a");
    mind.sends(attach::play(mind, speaker, &key)).await?;
    mind.side.tell(ToCore::SendPiece(SendPiece {
        repeat_key: key.clone(),
        piece: Some(attach::piece(0, 100, true)?),
    }));
    let reached = |message: &FromCore| match message {
        FromCore::OutputReached(reached) if reached.repeat_key == key => Some(reached.position),
        _ => None,
    };
    let position = mind.side.hears("how much is heard", reached).await?;
    ensure(position == HEARD, format!("{position} were heard"))?;
    Ok(key)
}

/// A host whose speaker plays so much of each sound and no more.
async fn plays_forty(mut session: Session) -> Result<(), FakeError> {
    let out = session.outbox();
    loop {
        match session.next().await? {
            Event::Halt { epoch } | Event::Release { epoch, .. } => {
                session.halt_done(epoch).await?;
            }
            Event::Piece(piece) => {
                let reached = Report::Reached(Reached { position: HEARD });
                forgetful::report(&out, &piece.repeat_key, piece.sending, reached).await?;
            }
            Event::Cut(cut) => {
                let end = Report::Ended(End {
                    position: Some(HEARD),
                    ..cut.end
                });
                forgetful::report(&out, &cut.repeat_key, cut.sending, end).await?;
            }
            Event::Message(message) => forgetful::answer(&out, message).await?,
            _ => {}
        }
    }
}

fn call() -> HostConnection {
    HostConnection {
        name: attach::CALL.to_owned(),
        reach: Reach::Elsewhere.into(),
        ..HostConnection::default()
    }
}

async fn attached_stays(subject: Subject) -> Outcome {
    let (flow, other) = two_brains(subject).await?;
    let with_call = |brains| {
        let mut spec = seated(&flow.place, brains)?;
        spec.host_connections = vec![call()];
        spec.routes.push(to_seat(attach::CALL, FAST));
        Ok::<_, Failure>(spec)
    };
    change(&flow.place, &with_call([BRAIN, BRAIN])?).await?;
    let (held, _) = Held::registered(&flow.place).await?;
    let speaker = flow.mind.device(attach::SPEAKER).await?;
    change(&flow.place, &with_call([OTHER, BRAIN])?).await?;
    // Both connections of the seat go over at once.
    let release = released(&held.side).await?;
    ensure(
        release.device_numbers.len() == 2 && release.device_numbers.contains(&speaker.number),
        format!("the host got {release:?}"),
    )?;
    released(&flow.desk).await?;
    let speaker = told(&other, &speaker, true).await?;
    let key = other.key("a");
    other.sends(attach::play(&other, &speaker, &key)).await?;
    let act = held.side.act().await?.envelope.unwrap_or_default();
    ensure(act.repeat_key == key, "another action came to the host")
}

async fn host_goes(subject: Subject) -> Outcome {
    let (flow, other) = two_brains(subject).await?;
    let with_host = |brains| {
        let mut spec = seated(&flow.place, brains)?;
        spec.routes.push(to_seat("host", DEEP));
        Ok::<_, Failure>(spec)
    };
    change(&flow.place, &with_host([BRAIN, BRAIN])?).await?;
    let text = flow.mind.device("host.text").await?;
    change(&flow.place, &with_host([BRAIN, OTHER])?).await?;
    let text = told(&other, &text, true).await?;
    let said = Say {
        text: "hello".to_owned(),
        ..Say::default()
    };
    let refused = flow
        .mind
        .action_of(&text, &flow.mind.key("late"), "say", &said);
    let answer = flow.mind.send(refused).await?;
    ensure(
        answer == Err(Refusal::NotHeld),
        format!("the brain before is told {answer:?}"),
    )?;
    other
        .sends(other.action_of(&text, &other.key("a"), "say", &said))
        .await?;
    // The devices of the other seat are not touched.
    not_released(&flow.desk)
}

async fn runs_on(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    desk.report(&key, 1, Report::Running(Running::default()));
    let mut spec = seated(&place, [OTHER, BRAIN])?;
    // As before: a connection starts again when the kinds of the spec change.
    spec.kinds.clear();
    change(&place, &spec).await?;
    let other = place.mind_of(OTHER).await?;
    let device = place.usable(&other).await?;
    let piece = OutputPiece {
        stream: "output".to_owned(),
        offset: 0,
        data: "x".into(),
        next_offset: 1,
    };
    desk.report(&key, 1, Report::Output(piece));
    let output = |message: &FromCore| {
        matches!(message, FromCore::ActionOutput(output) if output.repeat_key == key).then_some(())
    };
    mind.side.hears("the output", output).await?;
    other
        .sends(other.action(&device, &other.key("a"), "true"))
        .await?;
    let cancel = CancelAction {
        repeat_key: key.clone(),
    };
    mind.side.tell(ToCore::CancelAction(cancel));
    ensure(!desk.stop_of(&key).await?, "a cancel is told as a halt")?;
    desk.report(&key, 1, Report::Ended(done()));
    is(
        &mind.end_of(&key).await?,
        Ended::Done,
        EndReason::Unspecified,
    )?;
    let strange = |message: &FromCore| {
        matches!(message, FromCore::ActionOutput(_) | FromCore::ActionEnd(_)).then_some(())
    };
    let heard = other.side.mail.take(|came| strange(came.message.as_ref()?));
    ensure(heard.is_none(), "the other brain heard of it")
}

async fn stays(subject: Subject) -> Outcome {
    let (flow, other) = two_brains(subject).await?;
    // The other brain gets the seat that leads to nothing yet.
    let spec = seated(&flow.place, [BRAIN, OTHER])?;
    change(&flow.place, &spec).await?;
    flow.send(5, 6, false);
    flow.takes(5, 6, false).await?;
    not_released(&flow.desk)?;
    let list = other.side.mail.take(|message| match &message.message {
        Some(FromCore::DeviceList(list)) if !list.devices.is_empty() => Some(list.clone()),
        _ => None,
    });
    ensure(list.is_none(), format!("the other brain got {list:?}"))
}
