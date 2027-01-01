//! What a core does when a conversation is to be forgotten.

use std::path::Path;
use std::time::{Duration, Instant};

use adam_contract::body::v1alpha1::{ForgetRequest, event::Data};
use adam_contract::core::v1alpha1::BrainActivity;
use adam_contract::plugin::v1alpha1::{
    ActionsErased, ActionsForgotten, HaltDone, HaltToCore, Running, action_report::Report,
    core_to_plugin::Message as FromCore, halt_to_core, halt_to_plugin,
    plugin_to_core::Message as ToCore,
};
use adam_contract::text::v1alpha1::Say;
use tonic::Code;

use crate::suite::body::{BRAIN, COMMAND, DESK, Mind, Place, Side};
use crate::suite::core::{all_but, done, heard, names, say};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new(
            "a brain whose conversation is forgotten starts anew and knows nothing",
            starts_anew,
        ),
        Check::new(
            "nothing of a forgotten conversation is in the events or on the disk",
            leaves_nothing,
        ),
        Check::new(
            "a unit is told to erase until it has, and is named until then",
            units_left,
        ),
        Check::new(
            "the same call to forget deletes nothing that came after",
            forgets_once,
        ),
        Check::new(
            "a command of a forgotten conversation is named by a halt until it is erased",
            named_by_a_halt,
        ),
    ]
}

/// The units that are left.
async fn forget(place: &Place, key: &str, brain: &str) -> Result<Vec<String>, tonic::Status> {
    let mut host = place
        .host()
        .await
        .map_err(|Failure(problem)| tonic::Status::aborted(problem))?;
    let request = ForgetRequest {
        key: key.to_owned(),
        brain: brain.to_owned(),
    };
    Ok(host.forget(request).await?.into_inner().units_left)
}

async fn has_left(place: &Place, key: &str, wanted: &[&str]) -> Outcome {
    let left = forget(place, key, "").await?;
    ensure(
        left == wanted,
        format!("the units that are left are {left:?}"),
    )
}

/// What the desk is told to erase.
async fn told_to_erase(desk: &Side) -> Result<String, Failure> {
    desk.hears("an EraseActions", |message| match message {
        FromCore::EraseActions(erase) if erase.unit == DESK => Some(erase.key_prefix.clone()),
        _ => None,
    })
    .await
}

fn has_erased(desk: &Side, key_prefix: &str) {
    desk.tell(ToCore::ActionsErased(ActionsErased {
        unit: DESK.to_owned(),
        key_prefix: key_prefix.to_owned(),
    }));
}

async fn starts_anew(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let mut old = place.mind().await?;
    let mut host = place.host().await?;
    host.say(say("one", "one")).await?;
    let first = old.input("the first input").await?;
    let written = old.write("one", &[first.number], &[]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    let last = host.say(say("two", "two")).await?.into_inner().input;

    has_left(&place, "forget", &[]).await?;

    let new = place.mind().await?;
    ensure(
        new.records.is_empty() && new.snapshot.is_none() && new.next_record == 1,
        "the new brain gets a state",
    )?;
    ensure(
        new.inputs.is_empty(),
        format!("the new brain gets {:?}", new.inputs),
    )?;
    ensure(
        new.prefix != old.prefix,
        "its keys begin as those of the conversation before",
    )?;
    let again = host.say(say("two", "other words")).await?.into_inner();
    ensure(
        again.input == last,
        format!("a say of before comes again as input {}", again.input),
    )?;
    let next = host.say(say("three", "three")).await?.into_inner().input;
    let input = new.input("the next input").await?;
    ensure(
        next > last && input.number == next && heard(&input) == Some("three"),
        format!("after input {last} comes {input:?}"),
    )
}

/// A conversation with an input, a state, a text and an action, each of which holds `word`.
async fn talk(place: &Place, desk: &Side, mind: &mut Mind, word: &str) -> Result<String, Failure> {
    let mut host = place.host().await?;
    host.say(say(&mind.prefix, &format!("{word} heard")))
        .await?;
    let input = mind.input("the input").await?;
    mind.reports(BrainActivity::Working);
    let [text, command] = mind
        .side
        .hears("its devices", |message| {
            let FromCore::DeviceList(list) = message else {
                return None;
            };
            let named = |name: &str| {
                let mut devices = list.devices.iter();
                devices.find(|one| one.name == name && one.reachable)
            };
            Some([named("host.text")?.clone(), named(COMMAND)?.clone()])
        })
        .await?;
    let key = mind.key("text");
    let said = Say {
        text: format!("{word} said"),
        ..Say::default()
    };
    mind.sends(mind.action_of(&text, &key, "say", &said))
        .await?;
    mind.end_of(&key).await?;
    let key = mind.key("command");
    mind.sends(mind.action(&command, &key, &format!("echo {word} run")))
        .await?;
    desk.act().await?;
    let mut end = done();
    end.message = format!("{word} ended");
    desk.report(&key, 1, Report::Ended(end));
    mind.end_of(&key).await?;
    let state = format!("{word} kept");
    let written = mind.write(&state, &[input.number], &[]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    Ok(key)
}

/// The files below `folder` that hold `word`.
fn files_with(folder: &Path, word: &str) -> std::io::Result<Vec<String>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            found.extend(files_with(&entry.path(), word)?);
        } else if kind.is_file() {
            let bytes = std::fs::read(entry.path())?;
            if bytes
                .windows(word.len())
                .any(|part| part == word.as_bytes())
            {
                found.push(entry.path().display().to_string());
            }
        }
    }
    Ok(found)
}

async fn leaves_nothing(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (desk, _) = place.desk().await?;
    let mut mind = place.mind().await?;
    talk(&place, &desk, &mut mind, "marigold").await?;
    let body = place.folder.body();
    ensure(
        !files_with(&body, "marigold")?.is_empty(),
        "nothing of the conversation was on the disk, so the check says nothing",
    )?;

    let erased = tokio::spawn({
        let (desk, prefix) = (desk.clone(), mind.prefix.clone());
        async move {
            let told = told_to_erase(&desk).await?;
            ensure(told == prefix, format!("it is to erase {told}"))?;
            has_erased(&desk, &told);
            Ok::<_, Failure>(())
        }
    });
    has_left(&place, "forget", &[]).await?;
    erased.await.map_err(|error| Failure(error.to_string()))??;
    let mut mind = place.mind().await?;
    talk(&place, &desk, &mut mind, "larkspur").await?;

    let found = files_with(&body, "marigold")?;
    ensure(found.is_empty(), format!("it is still in {found:?}"))?;
    let mut events = place.events(0, 1).await?;
    while !said_in(&events, "larkspur") {
        let last = events.last().map_or(0, |event| event.id);
        events.extend(place.events(last, 1).await?);
    }
    ensure(
        !said_in(&events, "marigold"),
        "an event still holds what was said",
    )?;
    ensure(
        events.iter().zip(1..).all(|(event, id)| event.id == id),
        "an event has lost its place",
    )?;
    let erased = |data: &Data| matches!(data, Data::Erased(_));
    let forgotten = |data: &Data| matches!(data, Data::Forgotten(of) if of.brain == BRAIN);
    let data: Vec<_> = events
        .iter()
        .filter_map(|event| event.data.as_ref())
        .collect();
    ensure(
        data.iter().any(|data| erased(data)) && data.iter().any(|data| forgotten(data)),
        "no event says that a conversation was forgotten",
    )
}

fn said_in(events: &[adam_contract::body::v1alpha1::Event], word: &str) -> bool {
    events
        .iter()
        .any(|event| format!("{event:?}").contains(word))
}

async fn units_left(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let (mut mind, desk, key) = place.sent().await?;
    desk.report(&key, 1, Report::Ended(done()));
    mind.end_of(&key).await?;
    // The core lets go of the key, and the unit may still keep the output.
    let written = mind.write("over", &[], &[&key]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    desk.hears("a ForgetActions", |message| match message {
        FromCore::ForgetActions(forget) if forget.repeat_keys.contains(&key) => Some(()),
        _ => None,
    })
    .await?;
    desk.tell(ToCore::ActionsForgotten(ActionsForgotten {
        unit: DESK.to_owned(),
        repeat_keys: vec![key],
    }));

    let began = Instant::now();
    has_left(&place, "forget", &[DESK]).await?;
    let took = began.elapsed();
    ensure(
        took > Duration::from_secs(5) && took < Duration::from_secs(20),
        format!("it waited {took:?} for the unit"),
    )?;
    let told = told_to_erase(&desk).await?;
    ensure(told == mind.prefix, format!("it is to erase {told}"))?;

    place.restart().await?;
    let began = Instant::now();
    has_left(&place, "forget", &[DESK]).await?;
    let took = began.elapsed();
    ensure(
        took < Duration::from_secs(5),
        format!("it waited {took:?} for a unit that is away"),
    )?;
    let (desk, _) = place.desk().await?;
    let told = told_to_erase(&desk).await?;
    ensure(told == mind.prefix, format!("then it is to erase {told}"))?;
    has_erased(&desk, &told);
    has_left(&place, "forget", &[]).await
}

async fn forgets_once(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    place.mind().await?;
    has_left(&place, "forget", &[]).await?;
    let mut mind = place.mind().await?;
    let written = mind.write("after", &[], &[]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;

    has_left(&place, "forget", &[]).await?;
    match forget(&place, "forget", BRAIN).await {
        Err(status) if status.code() == Code::InvalidArgument => {}
        other => {
            return Err(Failure(format!(
                "the key with another call is answered {other:?}"
            )));
        }
    }
    place.restart().await?;
    has_left(&place, "forget", &[]).await?;

    let mind = place.mind().await?;
    ensure(
        mind.records == [(1, b"after".to_vec())],
        format!("the brain gets back {:?}", mind.records),
    )
}

async fn named_by_a_halt(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    desk.report(&key, 1, Report::Running(Running::default()));
    let call = forget(&place, "forget", "");
    let halts = async {
        let told = told_to_erase(&desk).await?;
        desk.holds_its_answers();
        let number = place.halt().await?;
        let epoch = desk
            .halts
            .wait("a Halt", |message| match &message.message {
                Some(halt_to_plugin::Message::Halt(halt)) => Some(halt.epoch),
                _ => None,
            })
            .await?;
        // The brain is ended too, before the halt or after it. The answer to the halt counts all the same.
        let released = desk
            .halts
            .wait("a Release", |message| match &message.message {
                Some(halt_to_plugin::Message::Release(release)) => Some(release.epoch),
                _ => None,
            })
            .await?;
        all_but(&desk, epoch, &key);
        if released > epoch {
            desk.tell_halt(HaltToCore {
                message: Some(halt_to_core::Message::HaltDone(HaltDone {
                    epoch: released,
                    ..HaltDone::default()
                })),
            });
        }
        names(&place, &[&key]).await?;
        has_erased(&desk, &told);
        names(&place, &[]).await?;
        ensure(told == mind.prefix, format!("it is to erase {told}"))?;
        Ok::<_, Failure>(number)
    };
    let (left, number) = tokio::join!(call, halts);
    let (left, number) = (left?, number?);
    ensure(
        left.is_empty(),
        format!("the units that are left are {left:?}"),
    )?;
    // What is still said of it counts for nothing.
    desk.report(&key, 1, Report::Ended(done()));
    place.resume(number).await?;
    let mind = place.mind().await?;
    let device = mind.device(COMMAND).await?;
    let key = mind.key("next");
    mind.sends(mind.action(&device, &key, "true")).await?;
    desk.act().await.map(|_| ())
}
