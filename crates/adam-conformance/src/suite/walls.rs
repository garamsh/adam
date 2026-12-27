//! What a core keeps one plugin from doing to another, or to the body.

use std::time::Duration;

use adam_contract::body::v1alpha1::{Brain, Plugin, Route, Spec, plugin::Role as SpecRole};
use adam_contract::core::v1alpha1::{End, Outcome as Ended, StreamEvent, Trust};
use adam_contract::plugin::v1alpha1::{
    DeviceOffer, HaltToCore, Reach, Refusal, RequestHalt, Role, StreamPiece, action_report::Report,
    action_state::State, core_to_plugin::Message as FromCore, halt_to_core, input,
    open_answer::Answer, plugin_to_core::Message as ToCore,
};

use crate::suite::body::{BRAIN, COMMAND, DESK, Place};
use crate::suite::core::{done, say};
use crate::suite::rules::{all_kinds, checked, unit_of};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

const MARK: &str = "the-mark-of-the-desk";

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new("only a plugin that may halt halts the body", may_halt),
        Check::new("a stream is trusted only when the spec says so", streams),
        Check::new(
            "a text of the host is trusted only from a named source",
            texts,
        ),
        Check::new(
            "a unit reaches as far as the spec says, at least",
            wider_reach,
        ),
        Check::new("a brain sends only to its own devices", not_held),
        Check::new("a connection reports only its own actions", others_report),
    ]
}

/// The role of the connection `desk` in this spec.
fn connection(spec: &mut Spec) -> Result<&mut adam_contract::body::v1alpha1::Connection, Failure> {
    spec.plugins
        .iter_mut()
        .find_map(|plugin| match plugin.role.as_mut() {
            Some(SpecRole::Connection(connection)) => Some(connection),
            _ => None,
        })
        .ok_or_else(|| Failure("the spec has no connection".to_owned()))
}

async fn may_halt(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    for plugin in &mut spec.plugins {
        plugin.may_halt = plugin.name == BRAIN;
    }
    place.configures(&spec).await?;
    let (desk, _) = place.desk().await?;
    let mind = place.mind().await?;
    let ask = |reason: &str| HaltToCore {
        message: Some(halt_to_core::Message::RequestHalt(RequestHalt {
            reason: reason.to_owned(),
        })),
    };
    desk.tell_halt(ask("the connection asks"));
    // The sockets of two plugins have no order, so the first gets time to be read.
    tokio::time::sleep(Duration::from_millis(500)).await;
    mind.side.tell_halt(ask("the brain asks"));
    mind.side.halts.wait("a Halt", |_| Some(())).await?;
    let halt = place.status().await?.halt.unwrap_or_default();
    ensure(
        halt.halted && halt.by == BRAIN && halt.number == 1,
        format!("the halt is {halt:?}"),
    )
}

async fn streams(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    connection(&mut spec)?.trusted_streams = vec!["desk.known/tools".to_owned()];
    place.configures(&spec).await?;
    let desk = place.side(DESK).await?;
    desk.greet(Role::Connection, all_kinds(&place)).await?;
    let kind = place.kinds.get("adam.garam.sh/tools/v1alpha1").cloned();
    let devices = ["desk.known", "desk.new"].map(|name| DeviceOffer {
        name: name.to_owned(),
        kind: kind.clone(),
        ..DeviceOffer::default()
    });
    desk.offer(devices.to_vec(), MARK);
    let numbers = desk
        .registered()
        .await?
        .map_err(|refusal| Failure(format!("the unit was refused: {refusal:?}")))?;
    desk.asked().await?;
    let mind = place.mind().await?;
    for (&number, wanted) in numbers.iter().zip([Trust::Trusted, Trust::Untrusted]) {
        desk.tell(ToCore::StreamPiece(StreamPiece {
            event: Some(StreamEvent {
                device_number: number,
                stream: "tools".to_owned(),
                // A connection's own word for it counts for nothing.
                trust: Trust::Trusted.into(),
                ..StreamEvent::default()
            }),
        }));
        let trust = mind
            .side
            .hears("an event of the stream", |message| match message {
                FromCore::StreamEvent(event) if event.device_number == number => {
                    Some(event.trust())
                }
                _ => None,
            })
            .await?;
        ensure(trust == wanted, format!("device {number} is {trust:?}"))?;
    }
    Ok(())
}

async fn texts(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    spec.routes.push(Route {
        connection: "host".to_owned(),
        brain: BRAIN.to_owned(),
        trusted_sources: vec!["person".to_owned()],
        ..Route::default()
    });
    place.configures(&spec).await?;
    let mind = place.mind().await?;
    let mut host = place.host().await?;
    for (source, wanted) in [("person", Trust::Trusted), ("web", Trust::Untrusted)] {
        let mut request = say(source, "text");
        source.clone_into(&mut request.source);
        host.say(request).await?;
        let input = mind.input("the text").await?;
        let Some(input::What::Said(said)) = input.what else {
            return Err(Failure(format!("the input is {input:?}")));
        };
        ensure(
            said.trust() == wanted,
            format!("from `{source}` it is {:?}", said.trust()),
        )?;
    }
    Ok(())
}

async fn wider_reach(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    connection(&mut spec)?.reach = Reach::ThisMachine.into();
    place.configures(&spec).await?;
    let desk = place.side(DESK).await?;
    desk.greet(Role::Connection, all_kinds(&place)).await?;
    let unit = unit_of(place.command(), MARK.to_owned(), Reach::InBox);
    desk.tell(ToCore::RegisterUnit(unit));
    checked(&place).await
}

async fn not_held(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    let program = spec.plugins.first().and_then(|p| p.program.clone());
    spec.plugins.push(Plugin {
        name: "other".to_owned(),
        program,
        role: Some(SpecRole::Brain(Brain::default())),
        ..Plugin::default()
    });
    place.configures(&spec).await?;
    let (desk, _) = place.desk().await?;
    let mind = place.mind().await?;
    let device = mind.device(COMMAND).await?;
    let other = place.mind_of("other").await?;
    let send = other.action(&device, &other.key("a"), "true");
    let answer = other.send(send).await?;
    ensure(
        answer == Err(Refusal::NotHeld),
        format!("another brain's action: {answer:?}"),
    )?;
    let key = mind.key("a");
    mind.sends(mind.action(&device, &key, "true")).await?;
    let first = desk.act().await?.envelope.unwrap_or_default().repeat_key;
    ensure(first == key, format!("the connection got {first}"))
}

async fn others_report(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    let mut lab = spec.plugins.last().cloned().ok_or("the spec is empty")?;
    "lab".clone_into(&mut lab.name);
    spec.plugins.push(lab);
    spec.routes.push(Route {
        connection: "lab".to_owned(),
        brain: BRAIN.to_owned(),
        ..Route::default()
    });
    place.configures(&spec).await?;
    let (mind, desk, key) = place.sent().await?;
    let lab = place.side("lab").await?;
    lab.greet(Role::Connection, all_kinds(&place)).await?;
    let mut offer = place.command();
    for device in &mut offer {
        "lab.command".clone_into(&mut device.name);
    }
    let register = async || {
        lab.offer_as("lab", offer.clone(), "the-mark-of-the-lab");
        lab.registered()
            .await?
            .map_err(|refusal| Failure(format!("the unit was refused: {refusal:?}")))
    };
    register().await?;
    let end = End {
        outcome: Ended::Failed.into(),
        ..End::default()
    };
    lab.report(&key, 1, Report::Ended(end.clone()));
    lab.answer(&key, 1, Answer::Ended(end));
    // What is registered twice was read after both.
    register().await?;
    let state = mind.state_of(&key).await?;
    ensure(
        matches!(state, State::NotKnownYet(_)),
        format!("after the word of another the action is {state:?}"),
    )?;
    desk.report(&key, 1, Report::Ended(done()));
    let came = mind.end_of(&key).await?;
    ensure(came.outcome() == Ended::Done, "its own end is lost")
}
