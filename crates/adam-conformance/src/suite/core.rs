//! The suite of the core. The program under test is started with `--dir`; the suite plays the launcher,
//! every plugin and the caller of the Body contract.

use std::path::PathBuf;
use std::time::Duration;

use adam_contract::DESCRIPTORS;
use adam_contract::body::v1alpha1::{
    BrainState, CancelRequest, KindPackage, ReadEventsRequest, SayRequest, event::Data,
    plugin::Role as SpecRole, read_events_response,
};
use adam_contract::core::v1alpha1::{
    Box as Contents, BrainActivity, Device, DeviceLimits, End, EndReason, Folder, Outcome as Ended,
    UnconfirmedStop,
};
use adam_contract::kind::Package;
use adam_contract::launcher::v1alpha1::core_to_launcher::Request;
use adam_contract::plugin::v1alpha1::{
    ActionsForgotten, CancelAction, DeviceOffer, HaltDone, HaltToCore, Input, NotStarted,
    OutputPiece, Refusal, Role, Running, StatePart, StateRefusal, StateWrite, UnitRefusal, Unknown,
    action_report::Report, action_state::State, core_to_plugin::Message as FromCore, halt_to_core,
    halt_to_plugin, input, late_answer, open_answer::Answer, plugin_to_core::Message as ToCore,
    state_write,
};
use adam_contract::text::v1alpha1::{Cause, Heard, Purpose, Say};
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, ExtensionDescriptor, ReflectMessage, Value};
use tonic::Code;

use crate::suite::body::{ARM, COMMAND, DESK, Mind, Place, Side, killed};
use crate::suite::outputs::MAX_AHEAD;
use crate::suite::place::now_ns;
use crate::suite::{
    Check, Failure, Outcome, Subject, attach, ensure, forget, outputs, pending, pools, seats,
    walls, whole,
};

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = vec![
        Check::new(
            "a spec with a field that the core does not know is refused",
            unknown_field,
        ),
        Check::new(
            "a kind with a part of a rule that the core does not know is refused",
            unknown_rule,
        ),
        Check::new(
            "a spec with a checker or an approval is refused by its name",
            later_parts,
        ),
        Check::new(
            "a spec that would open the body's folder is refused",
            body_folder,
        ),
        Check::new(
            "a program's digest that is neither empty nor of 32 bytes is refused",
            short_digest,
        ),
        Check::new(
            "a program without a digest is started without one",
            no_digest,
        ),
        Check::new("a spec that comes again changes nothing", same_spec),
        Check::new("the spec outlives the core", spec_stays),
        Check::new(
            "a kind from outside is taken without a change of the core",
            foreign_kind,
        ),
        Check::new(
            "a kind with another digest than its package is refused",
            other_digest,
        ),
        Check::new("an action goes to its device with its own bytes", passes_on),
        Check::new("an action from an epoch that is over is refused", old_epoch),
        Check::new("a key that comes again is not sent again", same_key),
        Check::new(
            "an intent outlives the core, and the connection is asked",
            asks,
        ),
        Check::new("answered `ended`: the brain gets that end", |s| {
            answered(s, Told::Ended)
        }),
        Check::new("answered `running`: the end comes later", |s| {
            answered(s, Told::Running)
        }),
        Check::new("answered `not started`: the key may be sent again", |s| {
            answered(s, Told::NotStarted)
        }),
        Check::new("answered `unknown`: the end is uncertain", |s| {
            answered(s, Told::Unknown)
        }),
        Check::new(
            "`not started` of what was heard to run is uncertain",
            memory_lost,
        ),
        Check::new(
            "another thing under the same name is asked nothing",
            other_identity,
        ),
        Check::new(
            "a cancel is sent again until it is carried out",
            cancel_holds,
        ),
        Check::new(
            "a halt stops what ended uncertain and still runs",
            halt_reaches_uncertain,
        ),
        Check::new("a halt outlives the core", halt_stays),
        Check::new("a resume ends only the halt that it names", resume_names),
        Check::new("a plugin that does not answer a halt is ended", hangs),
        Check::new(
            "an action not confirmed to have stopped is named until it ends",
            unconfirmed_named,
        ),
        Check::new(
            "a halt names what nobody has said of whether it runs",
            unanswered_named,
        ),
        Check::new(
            "a connection that ends while halted leaves what ran there named",
            unanswered_since,
        ),
        Check::new(
            "an action that ended uncertain is named until its key is let go of",
            uncertain_named,
        ),
        Check::new(
            "an answer to a halt that names no action of its own ends the plugin",
            unconfirmed_unknown,
        ),
        Check::new("a key that was not started can be given up", gives_up),
        Check::new("a key that is open cannot be given up", open_key),
        Check::new(
            "a brain stuck with no work leaves the body idle",
            stuck_idle,
        ),
        Check::new("an input comes until the brain has written it down", inputs),
        Check::new("a `say` that comes again is one input", say_again),
        Check::new(
            "a say or a cancel before the first spec is sent again",
            too_early,
        ),
        Check::new("the brain gets its state back", state_back),
        Check::new("what a brain that died had sent is released", released),
        Check::new("a text of the brain is an event, once", says),
        Check::new(
            "why a brain waits for its model is in an event and in the status",
            waits_for_model,
        ),
        Check::new("events are read from a cursor, over a restart too", events),
        Check::new("a key is forgotten when the brain holds the end", forgets),
    ];
    checks.extend(forget::checks());
    checks.extend(pending::checks());
    checks.extend(outputs::checks());
    checks.extend(walls::checks());
    checks.extend(attach::checks());
    checks.extend(seats::checks());
    checks.extend(pools::checks());
    checks.extend(whole::checks());
    checks
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Told {
    Ended,
    Running,
    NotStarted,
    Unknown,
}

pub(super) fn done() -> End {
    End {
        outcome: Ended::Done.into(),
        ended_ns: now_ns(),
        ..End::default()
    }
}

pub(super) fn is(end: &End, outcome: Ended, reason: EndReason) -> Outcome {
    ensure(
        end.outcome() == outcome && end.reason() == reason,
        format!("it ended {:?}, {:?}", end.outcome(), end.reason()),
    )
}

pub(super) fn say(key: &str, text: &str) -> SayRequest {
    SayRequest {
        key: key.to_owned(),
        brain: String::new(),
        source: "person".to_owned(),
        heard: Some(Heard {
            text: text.to_owned(),
            attachments: Vec::new(),
        }),
    }
}

fn is_invalid(answer: Result<u64, tonic::Status>, names: &str) -> Outcome {
    is_invalid_for(answer, &[names])
}

fn is_invalid_for(answer: Result<u64, tonic::Status>, names: &[&str]) -> Outcome {
    match answer {
        Err(status) if status.code() == Code::InvalidArgument => ensure(
            names.iter().all(|name| status.message().contains(name)),
            format!("the reason does not name {names:?}: {}", status.message()),
        ),
        other => Err(Failure(format!("the answer is {other:?}"))),
    }
}

/// The package of the arm, whose first rule of the option `carries` has `part` as well.
fn arm_with(carries: &str, part: &[u8]) -> Result<Vec<u8>, Failure> {
    let failed = |problem: String| Failure(format!("the package of the arm: {problem}"));
    let pool = DescriptorPool::decode(DESCRIPTORS).map_err(|error| failed(error.to_string()))?;
    let (Some(set), Some(option)) = (
        pool.get_message_by_name("google.protobuf.FileDescriptorSet"),
        pool.get_extension_by_name(carries),
    ) else {
        return Err(failed(format!("`{carries}` is not known")));
    };
    let mut set = DynamicMessage::decode(set, ARM).map_err(|error| failed(error.to_string()))?;
    ensure(
        add_to_rule(&mut set, &option, part),
        format!("the package of the arm has no `{carries}` to change"),
    )?;
    Ok(set.encode_to_vec())
}

/// Adds `part` to the first rule of the option in the message or below it, and says whether one is
/// there.
fn add_to_rule(message: &mut DynamicMessage, option: &ExtensionDescriptor, part: &[u8]) -> bool {
    if option.containing_message() == message.descriptor() && message.has_extension(option) {
        let rule = message.get_extension_mut(option).as_message_mut();
        return rule.is_some_and(|rule| rule.merge(part).is_ok());
    }
    message.fields_mut().any(|(_, value)| match value {
        Value::Message(inner) => add_to_rule(inner, option, part),
        Value::List(values) => values
            .iter_mut()
            .filter_map(Value::as_message_mut)
            .any(|inner| add_to_rule(inner, option, part)),
        _ => false,
    })
}

async fn unknown_rule(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let with = |package: Vec<u8>| -> Result<Vec<u8>, Failure> {
        let mut spec = place.spec()?;
        spec.kinds = vec![KindPackage {
            package: package.into(),
        }];
        Ok(spec.encode_to_vec())
    };
    // The field 1000 with the number 1.
    let field: &[u8] = &[0xc0, 0x3e, 0x01];
    let refused: [(&str, &str, &[u8]); 6] = [
        ("kind", "KindRule", field),
        ("action", "ActionRule", field),
        ("stream", "StreamRule", field),
        ("field", "FieldRule", field),
        // The value 1000 of `lasting` and of `delivery`.
        ("action", "ActionRule", &[0x38, 0xe8, 0x07]),
        ("stream", "StreamRule", &[0x10, 0xe8, 0x07]),
    ];
    for (option, rule, part) in refused {
        let package = arm_with(&format!("adam.kind.v1alpha1.{option}"), part)?;
        is_invalid_for(place.configure(with(package)?, 0).await, &[rule, "1000"])?;
    }
    // The same way of changing it, with nothing added.
    let same = arm_with("adam.kind.v1alpha1.action", &[])?;
    match place.configure(with(same)?, 0).await {
        Ok(_) => Ok(()),
        Err(status) => Err(Failure(format!(
            "the kind without the part is refused too: {status}"
        ))),
    }
}

async fn unknown_field(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?.encode_to_vec();
    // The field 1000 with the number 1.
    spec.extend([0xc0, 0x3e, 0x01]);
    is_invalid(place.configure(spec, 0).await, "1000")?;
    ensure(
        place.status().await?.revision == 0,
        "the spec is in force all the same",
    )
}

async fn later_parts(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut checked = place.spec()?;
    let mut approved = checked.clone();
    let (Some(first), Some(second)) = (checked.routes.first_mut(), approved.routes.first_mut())
    else {
        return Err(Failure("the spec of the check has no route".to_owned()));
    };
    first.checkers.push("rules".to_owned());
    second.approval = true;
    for (spec, named) in [
        (checked, "routes[0].checkers"),
        (approved, "routes[0].approval"),
    ] {
        is_invalid(place.configure(spec.encode_to_vec(), 0).await, named)?;
    }
    ensure(
        place.status().await?.revision == 0,
        "the spec is in force all the same",
    )
}

async fn body_folder(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let link = place.folder.work().join("link");
    std::os::unix::fs::symlink(place.folder.body(), &link)?;
    for source in [place.folder.body(), link, PathBuf::from("/")] {
        let mut spec = place.spec()?;
        if let Some(plugin) = spec.plugins.first_mut() {
            plugin.r#box = Some(Contents {
                folders: vec![Folder {
                    source: source.to_string_lossy().into_owned(),
                    target: "/work".to_owned(),
                    writable: false,
                }],
                ..Contents::default()
            });
        }
        is_invalid(place.configure(spec.encode_to_vec(), 0).await, "source")?;
    }
    Ok(())
}

async fn short_digest(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let spec = place.spec()?;
    let mut short = spec.clone();
    if let Some(program) = short.plugins.first_mut().and_then(|p| p.program.as_mut()) {
        program.digest = vec![7; 31].into();
    }
    is_invalid(
        place.configure(short.encode_to_vec(), 0).await,
        "plugins[0].program.digest",
    )?;
    // The same spec with the whole digest is taken.
    place.configures(&spec).await?;
    Ok(())
}

/// As in a cluster, where the image is named by digest.
async fn no_digest(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    for program in spec.plugins.iter_mut().filter_map(|p| p.program.as_mut()) {
        program.digest = Vec::new().into();
    }
    place.configures(&spec).await?;
    let started = place
        .asked
        .wait("a StartPlugin", |request| match request {
            Request::StartPlugin(start) => Some(start.clone()),
            _ => None,
        })
        .await?;
    ensure(
        started.program.is_some_and(|p| p.digest.is_empty()),
        "the launcher is given a digest",
    )
}

async fn same_spec(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    let first = place.configures(&spec).await?;
    let desk = place.side(DESK).await?;
    ensure(
        place.configures(&spec).await? == first,
        "the same spec has a new revision",
    )?;
    spec.name = "other".to_owned();
    let second = place.configure(spec.encode_to_vec(), first).await?;
    ensure(
        second == first + 1,
        "another spec has no revision of its own",
    )?;
    // Sent again after a lost answer, it is in force already.
    let again = place.configure(spec.encode_to_vec(), first).await?;
    ensure(again == second, "the same call again has another answer")?;
    spec.name = "third".to_owned();
    match place.configure(spec.encode_to_vec(), first).await {
        Err(status) if status.code() == Code::FailedPrecondition => {}
        other => return Err(Failure(format!("replacing the first again: {other:?}"))),
    }
    let ended = place
        .asked
        .take(|request| matches!(request, Request::EndPlugin(_)).then_some(()));
    ensure(ended.is_none(), format!("{} was ended for it", desk.name))
}

async fn spec_stays(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let before = place.status().await?;
    place.side(DESK).await?;
    place.restart().await?;
    place.side(DESK).await?;
    let after = place.status().await?;
    ensure(
        after.revision == before.revision && after.run_id != before.run_id,
        format!("revision {} and run {}", after.revision, after.run_id),
    )
}

pub(super) fn arm(package: &Package) -> Vec<DeviceOffer> {
    vec![DeviceOffer {
        name: "desk.arm".to_owned(),
        kind: Some(package.version.clone()),
        limits: Some(DeviceLimits {
            max_ahead: MAX_AHEAD,
            ..DeviceLimits::default()
        }),
        ..DeviceOffer::default()
    }]
}

pub(super) async fn with_arm(subject: Subject) -> Result<(Place, Side, Package), Failure> {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    spec.kinds = vec![KindPackage {
        package: ARM.to_vec().into(),
    }];
    place.configures(&spec).await?;
    let package = Package::parse(ARM)?;
    let side = place.side(DESK).await?;
    side.greet(Role::Connection, vec![package.version.clone()])
        .await?;
    Ok((place, side, package))
}

async fn foreign_kind(subject: Subject) -> Outcome {
    let (place, side, package) = with_arm(subject).await?;
    side.offer(arm(&package), "the-mark-of-the-arm");
    let numbers = side.registered().await?;
    ensure(
        matches!(&numbers, Ok(numbers) if numbers.len() == 1),
        format!("the registration was answered with {numbers:?}"),
    )?;
    side.asked().await?;
    let mind = place.mind().await?;
    let device = mind.device("desk.arm").await?;
    ensure(
        device.kind.as_ref() == Some(&package.version),
        "the brain sees it as another kind",
    )?;
    let (Some(action), key) = (package.actions.keys().next(), mind.key("a")) else {
        return Err(Failure("the package has no action".to_owned()));
    };
    mind.sends(mind.action_of(&device, &key, action, &()))
        .await?;
    side.act().await?;
    Ok(())
}

async fn other_digest(subject: Subject) -> Outcome {
    let (_place, side, package) = with_arm(subject).await?;
    let mut offer = arm(&package);
    if let Some(kind) = offer.first_mut().and_then(|offer| offer.kind.as_mut()) {
        kind.digest = vec![7; 32].into();
    }
    side.offer(offer, "the-mark-of-the-arm");
    let answer = side.registered().await?;
    ensure(
        answer == Err(UnitRefusal::Kind),
        format!("the registration was answered with {answer:?}"),
    )?;
    // The connection may send another.
    side.offer(arm(&package), "the-mark-of-the-arm");
    ensure(
        side.registered().await?.is_ok(),
        "the right one is refused too",
    )
}

const SECOND_NS: i64 = 1_000_000_000;

async fn passes_on(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (desk, asked) = place.desk().await?;
    ensure(asked.is_empty(), "a new body asks for actions")?;
    let mind = place.mind().await?;
    let device = mind.device(COMMAND).await?;
    let key = mind.key("a");
    let send = mind.action(&device, &key, "echo hello");
    let content = send.content.clone();
    let valid_ns = i64::from(send.valid_for_ms) * 1_000_000;
    let before = now_ns();
    ensure(mind.sends(send).await? == 1, "the first sending is not 1")?;
    let act = desk.act().await?;
    // It is valid from when the core got it, give or take what two clocks of one machine differ by.
    let expires = before + valid_ns - SECOND_NS..=now_ns() + valid_ns + SECOND_NS;
    let envelope = act.envelope.unwrap_or_default();
    ensure(act.content == content, "the content was changed")?;
    ensure(
        envelope.run_id == mind.run_id
            && envelope.repeat_key == key
            && envelope.sending == 1
            && envelope.device_number == device.number
            && envelope.epoch == device.epoch
            && expires.contains(&envelope.expires_ns),
        format!("the envelope is {envelope:?}"),
    )?;
    desk.report(&key, 1, Report::Running(Running::default()));
    mind.told_state(&key, |state| matches!(state, State::Running(_)))
        .await?;
    desk.report(
        &key,
        1,
        Report::Output(OutputPiece {
            stream: "output".to_owned(),
            offset: 0,
            data: "x".into(),
            next_offset: 1,
        }),
    );
    mind.side
        .hears("a piece of output", |message| match message {
            FromCore::ActionOutput(output) if output.repeat_key == key => Some(()),
            _ => None,
        })
        .await?;
    desk.report(&key, 1, Report::Ended(done()));
    is(
        &mind.end_of(&key).await?,
        Ended::Done,
        EndReason::Unspecified,
    )
}

async fn old_epoch(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (_desk, _) = place.desk().await?;
    let mind = place.mind().await?;
    let old = mind.device(COMMAND).await?;
    let number = place.halt().await?;
    let answer = mind.send(mind.action(&old, &mind.key("a"), "true")).await?;
    ensure(
        matches!(answer, Err(Refusal::Halted | Refusal::OldEpoch)),
        format!("while it is halted: {answer:?}"),
    )?;
    place.resume(number).await?;
    let answer = mind.send(mind.action(&old, &mind.key("a"), "true")).await?;
    ensure(
        answer == Err(Refusal::OldEpoch),
        format!("after it was halted: {answer:?}"),
    )
}

async fn same_key(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    let device = place.device_again(&mind).await?;
    mind.side
        .tell(ToCore::SendAction(mind.action(&device, &key, "true")));
    mind.told_state(&key, |_| true).await?;
    let other = mind.send(mind.action(&device, &key, "false")).await?;
    ensure(
        other == Err(Refusal::KeyUsed),
        format!("other content under the key: {other:?}"),
    )?;
    desk.report(&key, 1, Report::Ended(done()));
    mind.end_of(&key).await?;
    mind.side
        .tell(ToCore::SendAction(mind.action(&device, &key, "true")));
    let state = mind.told_state(&key, |_| true).await?;
    ensure(
        matches!(state, State::Ended(_)),
        format!("sent once more it is {state:?}"),
    )?;
    mind.sends(mind.action(&device, &mind.key("b"), "true"))
        .await?;
    let next = desk.act().await?.envelope.unwrap_or_default().repeat_key;
    ensure(next == mind.key("b"), "the action was sent twice")
}

impl Place {
    /// The device as the status has it, for a brain that has taken the list already.
    pub(super) async fn device_again(&self, mind: &Mind) -> Result<Device, Failure> {
        let status = self.status().await?;
        status
            .units
            .into_iter()
            .flat_map(|unit| unit.devices)
            .find(|device| device.name == COMMAND)
            .ok_or_else(|| Failure(format!("no {COMMAND} for {}", mind.side.name)))
    }
}

async fn asks(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let (_, _, key) = place.sent().await?;
    place.restart().await?;
    let mind = place.mind().await?;
    let state = mind.state_of(&key).await?;
    ensure(
        matches!(state, State::NotKnownYet(_)),
        format!("before the connection is asked it is {state:?}"),
    )?;
    let (desk, asked) = place.desk().await?;
    ensure(
        matches!(asked.as_slice(), [one] if one.repeat_key == key && one.sending == 1
            && one.device == COMMAND && one.r#type == "start"),
        format!("it asks for {asked:?}"),
    )?;
    desk.answer(&key, 1, Answer::Ended(done()));
    is(
        &mind.end_of(&key).await?,
        Ended::Done,
        EndReason::Unspecified,
    )
}

async fn answered(subject: Subject, how: Told) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    place.lose(&desk);
    let (desk, asked) = place.desk().await?;
    ensure(asked.len() == 1, format!("it asks for {asked:?}"))?;
    match how {
        Told::Ended => {
            desk.answer(&key, 1, Answer::Ended(done()));
            is(
                &mind.end_of(&key).await?,
                Ended::Done,
                EndReason::Unspecified,
            )
        }
        Told::Running => {
            desk.answer(&key, 1, Answer::Running(Running::default()));
            mind.told_state(&key, |state| matches!(state, State::Running(_)))
                .await?;
            desk.report(&key, 1, Report::Ended(done()));
            is(
                &mind.end_of(&key).await?,
                Ended::Done,
                EndReason::Unspecified,
            )
        }
        Told::Unknown => {
            desk.answer(&key, 1, Answer::Unknown(Unknown {}));
            is(
                &mind.end_of(&key).await?,
                Ended::Uncertain,
                EndReason::Unknown,
            )
        }
        Told::NotStarted => {
            desk.answer(&key, 1, Answer::NotStarted(NotStarted {}));
            mind.told_state(&key, |state| matches!(state, State::NotStarted(_)))
                .await?;
            let device = place.usable(&mind).await?;
            let sending = mind.sends(mind.action(&device, &key, "true")).await?;
            ensure(sending == 2, format!("the next sending is {sending}"))?;
            desk.act().await?;
            // A word about the first sending changes nothing any more.
            desk.report(&key, 1, Report::Ended(done()));
            desk.report(
                &key,
                2,
                Report::Ended(End {
                    outcome: Ended::Failed.into(),
                    reason: EndReason::Kind.into(),
                    ..End::default()
                }),
            );
            is(&mind.end_of(&key).await?, Ended::Failed, EndReason::Kind)
        }
    }
}

impl Place {
    /// The connection dies.
    pub(super) fn lose(&self, side: &Side) {
        side.hang_up();
        self.table().remove(&side.name);
        self.ends
            .put(killed(side.name.clone(), side.instance.clone()));
    }

    /// The device, once the unit has answered for its open actions.
    pub(super) async fn usable(&self, mind: &Mind) -> Result<Device, Failure> {
        let now = self.device_again(mind).await?;
        loop {
            let device = mind.device(COMMAND).await?;
            if device.number == now.number {
                return Ok(device);
            }
        }
    }
}

async fn memory_lost(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    desk.report(&key, 1, Report::Running(Running::default()));
    mind.told_state(&key, |state| matches!(state, State::Running(_)))
        .await?;
    place.lose(&desk);
    let (desk, _) = place.desk().await?;
    desk.answer(&key, 1, Answer::NotStarted(NotStarted {}));
    let end = mind.end_of(&key).await?;
    is(&end, Ended::Uncertain, EndReason::MemoryLost)
}

async fn other_identity(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    place.lose(&desk);
    let (_desk, asked) = place.desk_with("the-mark-of-another").await?;
    ensure(asked.is_empty(), format!("it asks for {asked:?}"))?;
    let end = mind.end_of(&key).await?;
    is(&end, Ended::Uncertain, EndReason::OtherIdentity)
}

async fn cancel_holds(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    let cancel = CancelAction {
        repeat_key: key.clone(),
    };
    mind.side.tell(ToCore::CancelAction(cancel));
    ensure(!desk.stop_of(&key).await?, "a cancel is told as a halt")?;
    // The connection dies before it carried it out, and the core after that.
    place.lose(&desk);
    let (desk, _) = place.desk().await?;
    desk.answer(&key, 1, Answer::Running(Running::default()));
    // A stop may come before the answer is read, so it does not show that the answer was.
    mind.told_state(&key, |state| matches!(state, State::Running(_)))
        .await?;
    desk.stop_of(&key).await?;
    place.restart().await?;
    let (desk, _) = place.desk().await?;
    desk.answer(&key, 1, Answer::Running(Running::default()));
    desk.stop_of(&key).await?;
    place.lose(&desk);
    let (desk, _) = place.desk().await?;
    desk.answer(&key, 1, Answer::NotStarted(NotStarted {}));
    let mind = place.mind().await?;
    let end = mind.end_of(&key).await?;
    // It was heard to run, so its memory is lost and not its start.
    is(&end, Ended::Uncertain, EndReason::MemoryLost)
}

/// The halt comes when the command was given up already, and is over when its computer is back.
async fn halt_reaches_uncertain(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut spec = place.spec()?;
    if let Some(SpecRole::Connection(connection)) = spec.plugins.iter_mut().find_map(|plugin| {
        plugin
            .role
            .as_mut()
            .filter(|role| matches!(role, SpecRole::Connection(_)))
    }) {
        connection.away_limit_ms = 200;
    }
    place.configures(&spec).await?;
    let (mut mind, desk, key) = place.sent().await?;
    place.lose(&desk);
    let late = place.side(DESK).await?;
    let end = mind.end_of(&key).await?;
    is(&end, Ended::Uncertain, EndReason::AwayTooLong)?;
    // The brain holds that end, so the key is settled too.
    let written = mind.write("uncertain", &[], &[&key]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    let number = place.halt().await?;
    place.resume(number).await?;
    late.greet(Role::Connection, place.kinds.values().cloned().collect())
        .await?;
    late.offer(place.command(), "the-mark-of-the-desk");
    late.registered()
        .await?
        .map_err(|r| Failure(format!("{r:?}")))?;
    let asked = late.asked().await?;
    ensure(
        asked.iter().any(|one| one.repeat_key == key),
        "it does not ask about it once more",
    )?;
    late.answer(&key, 1, Answer::Running(Running::default()));
    ensure(
        late.stop_of(&key).await?,
        "it is stopped by a cancel and not by the halt",
    )?;
    late.report(
        &key,
        1,
        Report::Ended(End {
            outcome: Ended::Cancelled.into(),
            reason: EndReason::Halt.into(),
            ..End::default()
        }),
    );
    let mut heard = Vec::new();
    while heard.len() < 2 {
        let input = mind.input("news of the uncertain action").await?;
        if let Some(input::What::LateAnswer(late)) = input.what {
            ensure(late.repeat_key == key, "the news is of another action")?;
            heard.extend(late.answer);
        }
    }
    ensure(
        matches!(
            heard.as_slice(),
            [late_answer::Answer::Running(_), late_answer::Answer::Ended(end)]
                if end.outcome() == Ended::Cancelled
        ),
        format!("the brain heard {heard:?}"),
    )
}

async fn halt_stays(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let (_mind, desk, key) = place.sent().await?;
    let number = place.halt().await?;
    desk.halts
        .wait("a Halt", |message| {
            matches!(message.message, Some(halt_to_plugin::Message::Halt(_))).then_some(())
        })
        .await?;
    place.restart().await?;
    let status = place.status().await?;
    let halt = status.halt.unwrap_or_default();
    ensure(
        halt.halted && halt.number == number,
        format!("after a restart: {halt:?}"),
    )?;
    let (desk, _) = place.desk().await?;
    desk.answer(&key, 1, Answer::Running(Running::default()));
    ensure(desk.stop_of(&key).await?, "it is not stopped by the halt")?;
    let mind = place.mind().await?;
    ensure(
        mind.inputs
            .iter()
            .any(|input| matches!(input.what, Some(input::What::Halted(_)))),
        "the brain does not hear of the halt before CaughtUp",
    )
}

async fn resume_names(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let first = place.halt().await?;
    ensure(!place.resume(first).await?, "it is halted after a resume")?;
    let second = place.halt().await?;
    ensure(second > first, "a halt has no number of its own")?;
    // The first resume comes once more: a success that ends nothing.
    ensure(place.resume(first).await?, "an old resume ended a new halt")?;
    let third = place.halt().await?;
    match place.resume(second).await {
        Err(status) if status.code() == Code::FailedPrecondition => {}
        other => return Err(Failure(format!("a halt that is not the newest: {other:?}"))),
    }
    match place.resume(third + 1).await {
        Err(status) if status.code() == Code::InvalidArgument => {}
        other => return Err(Failure(format!("a halt that never was: {other:?}"))),
    }
    ensure(!place.resume(third).await?, "it is still halted")
}

async fn hangs(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (desk, _) = place.desk().await?;
    desk.holds_its_answers();
    place.halt().await?;
    let instance = place
        .asked
        .wait("an EndPlugin", |request| match request {
            Request::EndPlugin(end) if end.plugin == DESK => Some(end.instance.clone()),
            _ => None,
        })
        .await?;
    ensure(instance == desk.instance, "another start was ended")?;
    place.side(DESK).await?;
    Ok(())
}

/// The answer to the next halt, which the test writes itself, names this key.
async fn halted_but_for(desk: &Side, place: &Place, key: &str) -> Result<u64, Failure> {
    let (number, epoch) = halted(desk, place).await?;
    all_but(desk, epoch, key);
    Ok(number)
}

/// Halts the body and leaves the answer to the test. Gives the halt's number and its epoch.
async fn halted(desk: &Side, place: &Place) -> Result<(u64, u64), Failure> {
    desk.holds_its_answers();
    let number = place.halt().await?;
    let epoch = desk
        .halts
        .wait("a Halt", |message| match &message.message {
            Some(halt_to_plugin::Message::Halt(halt)) => Some(halt.epoch),
            _ => None,
        })
        .await?;
    Ok((number, epoch))
}

/// The answer to a halt that names this key.
pub(super) fn all_but(desk: &Side, epoch: u64, key: &str) {
    let stop = UnconfirmedStop {
        repeat_key: key.to_owned(),
        reason: "out of reach".to_owned(),
    };
    desk.tell_halt(HaltToCore {
        message: Some(halt_to_core::Message::HaltDone(HaltDone {
            epoch,
            unconfirmed: vec![stop],
            more_unconfirmed: false,
        })),
    });
}

/// Waits until the status names these actions beside the halt.
pub(super) async fn names(place: &Place, wanted: &[&str]) -> Outcome {
    let mut named = Vec::new();
    for _ in 0..50 {
        let halt = place.status().await?.halt.unwrap_or_default();
        named = halt.unconfirmed.into_iter().map(|s| s.repeat_key).collect();
        if named == wanted {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(Failure(format!("the status names {named:?}")))
}

async fn unconfirmed_named(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (_mind, desk, key) = place.sent().await?;
    let number = halted_but_for(&desk, &place, &key).await?;
    names(&place, &[&key]).await?;
    ensure(!place.resume(number).await?, "it is halted after a resume")?;
    // A resume stops nothing, so the action is named still.
    names(&place, &[&key]).await?;
    desk.report(
        &key,
        1,
        Report::Ended(End {
            outcome: Ended::Cancelled.into(),
            reason: EndReason::Halt.into(),
            ..End::default()
        }),
    );
    names(&place, &[]).await
}

async fn unanswered_named(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let (_mind, desk, key) = place.sent().await?;
    place.lose(&desk);
    place.halt().await?;
    names(&place, &[&key]).await?;
    place.restart().await?;
    names(&place, &[&key]).await?;
    let (desk, _) = place.desk().await?;
    desk.answer(&key, 1, Answer::Ended(done()));
    names(&place, &[]).await
}

async fn unanswered_since(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (_mind, desk, key) = place.sent().await?;
    place.halt().await?;
    names(&place, &[]).await?;
    place.lose(&desk);
    names(&place, &[&key]).await
}

async fn uncertain_named(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mut mind, desk, key) = place.sent().await?;
    halted_but_for(&desk, &place, &key).await?;
    names(&place, &[&key]).await?;
    desk.report(
        &key,
        1,
        Report::Ended(End {
            outcome: Ended::Uncertain.into(),
            reason: EndReason::Unknown.into(),
            ..End::default()
        }),
    );
    mind.end_of(&key).await?;
    names(&place, &[&key]).await?;
    let written = mind.write("uncertain", &[], &[&key]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    desk.hears("a ForgetActions", |message| match message {
        FromCore::ForgetActions(forget) if forget.repeat_keys.contains(&key) => Some(()),
        _ => None,
    })
    .await?;
    // The connection may not have read that when it answers the next halt. Its answer to the one after
    // that is on another socket than the word that it let go, and read later.
    halted_but_for(&desk, &place, &key).await?;
    let (_, epoch) = halted(&desk, &place).await?;
    desk.tell(ToCore::ActionsForgotten(ActionsForgotten {
        unit: DESK.to_owned(),
        repeat_keys: vec![key.clone()],
    }));
    names(&place, &[]).await?;
    all_but(&desk, epoch, &key);
    tokio::time::sleep(Duration::from_millis(300)).await;
    names(&place, &[]).await?;
    let units = place.status().await?.units;
    ensure(
        units
            .iter()
            .any(|unit| unit.unit == DESK && unit.registered),
        "the connection was ended for a key that it was told to forget",
    )
}

async fn unconfirmed_unknown(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (desk, _) = place.desk().await?;
    halted_but_for(&desk, &place, "no-such-action").await?;
    let instance = place
        .asked
        .wait("an EndPlugin", |request| match request {
            Request::EndPlugin(end) if end.plugin == DESK => Some(end.instance.clone()),
            _ => None,
        })
        .await?;
    ensure(instance == desk.instance, "another start was ended")
}

/// A brain that was cancelled before its command had started gives the key up.
async fn gives_up(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    desk.report(&key, 1, Report::NotStarted(NotStarted {}));
    mind.told_state(&key, |state| matches!(state, State::NotStarted(_)))
        .await?;
    place.lose(&mind.side);
    let request = CancelRequest {
        key: "c".to_owned(),
        ..CancelRequest::default()
    };
    place.host().await?.cancel(request).await?;
    let mut mind = place.mind().await?;
    let state = mind.state_of(&key).await?;
    ensure(
        matches!(state, State::NotStarted(_)),
        format!("its state is {state:?}"),
    )?;
    let inputs: Vec<_> = mind.inputs.iter().map(|input| input.number).collect();
    let written = mind.write("not run", &inputs, &[&key]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    mind.reports(BrainActivity::Idle);
    place.becomes_idle().await
}

/// A brain that needs a person holds the body from being idle only while it has work left.
async fn stuck_idle(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let mind = place.mind().await?;
    mind.reports_stuck(false);
    let busy = place.status().await?;
    ensure(!busy.idle, "a brain stuck with work left counts as idle")?;
    mind.reports_stuck(true);
    place.becomes_idle().await
}

async fn open_key(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mut mind, desk, key) = place.sent().await?;
    let written = mind.write("too early", &[], &[&key]).await?;
    ensure(
        written == Err(StateRefusal::OpenKey),
        format!("the write was answered with {written:?}"),
    )?;
    desk.report(&key, 1, Report::Ended(done()));
    mind.end_of(&key).await?;
    let written = mind.write("now", &[], &[&key]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )
}

pub(super) fn heard(input: &Input) -> Option<&str> {
    match &input.what {
        Some(input::What::Said(said)) => said.heard.as_ref().map(|heard| heard.text.as_str()),
        _ => None,
    }
}

async fn inputs(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let mind = place.mind().await?;
    let mut host = place.host().await?;
    for text in ["one", "two"] {
        host.say(say(text, text)).await?;
    }
    let first = mind.input("the first input").await?;
    let second = mind.input("the second input").await?;
    ensure(
        heard(&first) == Some("one") && second.number == first.number + 1,
        "the inputs are not in their order",
    )?;
    place.restart().await?;
    let mut mind = place.mind().await?;
    let texts: Vec<_> = mind.inputs.iter().filter_map(heard).collect();
    ensure(texts == ["one", "two"], format!("again it gets {texts:?}"))?;
    let written = mind.write("one", &[first.number], &[]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    place.restart().await?;
    let mind = place.mind().await?;
    let texts: Vec<_> = mind.inputs.iter().filter_map(heard).collect();
    ensure(
        texts == ["two"],
        format!("after the record it gets {texts:?}"),
    )
}

async fn too_early(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let mut host = place.host().await?;
    let cancel = CancelRequest {
        key: "c1".to_owned(),
        ..CancelRequest::default()
    };
    for (call, answer) in [
        ("say", host.say(say("k1", "go")).await.map(drop)),
        ("cancel", host.cancel(cancel).await.map(drop)),
    ] {
        ensure(
            matches!(&answer, Err(status) if status.code() == Code::Unavailable),
            format!("{call} before the first spec is answered {answer:?}"),
        )?;
    }

    place.configures(&place.spec()?).await?;
    let mind = place.mind().await?;
    ensure(mind.inputs.is_empty(), "a refused call left an input")?;
    // The same call again, as the caller sends it.
    let number = host.say(say("k1", "go")).await?.into_inner().input;
    let got = mind.input("the input").await?;
    ensure(
        got.number == number && heard(&got) == Some("go"),
        format!("the brain got {got:?} for input {number}"),
    )
}

async fn say_again(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let mut host = place.host().await?;
    let first = host.say(say("k", "one")).await?.into_inner().input;
    place.restart().await?;
    let mut host = place.host().await?;
    let again = host.say(say("k", "one")).await?.into_inner().input;
    ensure(first == again, "the same key is a second input")?;
    match host.say(say("k", "two")).await {
        Err(status) if status.code() == Code::InvalidArgument => {}
        other => return Err(Failure(format!("other content under the key: {other:?}"))),
    }
    let mind = place.mind().await?;
    ensure(
        mind.inputs.len() == 1,
        format!("the brain gets {} inputs", mind.inputs.len()),
    )
}

async fn state_back(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let mut mind = place.mind().await?;
    let first = mind.next_record;
    for content in ["one", "two"] {
        let written = mind.write(content, &[], &[]).await?;
        ensure(
            written.is_ok(),
            format!("the write was refused: {written:?}"),
        )?;
    }
    // A record that comes again is one record; with other content it is refused.
    for (content, wanted) in [("two", Ok(())), ("other", Err(StateRefusal::Number))] {
        mind.next_record = first + 1;
        let written = mind.write(content, &[], &[]).await?;
        ensure(written == wanted, format!("again `{content}`: {written:?}"))?;
    }
    let prefix = mind.prefix.clone();
    place.restart().await?;
    let mut mind = place.mind().await?;
    ensure(mind.prefix == prefix, "the keys begin otherwise now")?;
    ensure(
        mind.next_record == first + 2
            && mind.records == [(first, b"one".to_vec()), (first + 1, b"two".to_vec())],
        format!("the records are {:?}", mind.records),
    )?;
    mind.side.tell(ToCore::StateWrite(StateWrite {
        what: Some(state_write::What::SnapshotUpTo(first + 1)),
        part: Some(StatePart {
            data: "both".into(),
            last: true,
        }),
        ..StateWrite::default()
    }));
    mind.side
        .hears("an answer to the snapshot", |message| {
            matches!(message, FromCore::StateStored(_)).then_some(())
        })
        .await?;
    let written = mind.write("three", &[], &[]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    place.restart().await?;
    let mind = place.mind().await?;
    ensure(
        mind.snapshot == Some((first + 1, b"both".to_vec()))
            && mind.records == [(first + 2, b"three".to_vec())],
        format!("after a snapshot: {:?}, {:?}", mind.snapshot, mind.records),
    )
}

async fn released(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mind, desk, key) = place.sent().await?;
    let old = place.device_again(&mind).await?;
    place.lose(&mind.side);
    let release = desk
        .halts
        .wait("a Release", |message| match &message.message {
            Some(halt_to_plugin::Message::Release(release)) => Some(release.clone()),
            _ => None,
        })
        .await?;
    ensure(
        release.device_numbers == [old.number] && release.epoch > old.epoch,
        format!("it is {release:?}"),
    )?;
    desk.report(&key, 1, Report::NotStarted(NotStarted {}));
    let mind = place.mind().await?;
    let device = mind.device(COMMAND).await?;
    ensure(device.epoch == release.epoch, "the list has another epoch")?;
    let state = mind.known_state_of(&key).await?;
    ensure(
        matches!(state, State::NotStarted(_)),
        format!("its state is {state:?}"),
    )?;
    let sending = mind.sends(mind.action(&device, &key, "true")).await?;
    ensure(sending == 2, format!("the next sending is {sending}"))
}

async fn says(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let mind = place.mind().await?;
    let device = mind.device("host.text").await?;
    let text = Say {
        text: "the key was refused".to_owned(),
        purpose: Purpose::Report.into(),
        cause: Cause::KeyRefused.into(),
        ..Say::default()
    };
    let key = mind.key("t");
    let send = mind.action_of(&device, &key, "say", &text);
    mind.sends(send.clone()).await?;
    is(
        &mind.end_of(&key).await?,
        Ended::Done,
        EndReason::Unspecified,
    )?;
    mind.side.tell(ToCore::SendAction(send));
    mind.told_state(&key, |_| true).await?;
    let last = place.status().await?.last_event;
    let events = place.events(0, usize::try_from(last)?).await?;
    let said: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.data {
            Some(Data::Said(said)) => said.say.clone(),
            _ => None,
        })
        .collect();
    ensure(said == [text], format!("the events say {said:?}"))
}

async fn waits_for_model(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let mind = place.mind().await?;
    let waits = |state: &BrainState| {
        state.activity() == BrainActivity::WaitingForModel && state.cause() == Cause::UsageLimit
    };
    mind.reports_waiting(Cause::UsageLimit);
    let found = tokio::time::timeout(crate::suite::mail::SOON, async {
        let (mut after, mut told) = (0, None);
        while told.is_none() {
            for event in place.events(after, 1).await? {
                after = event.id;
                told = match event.data {
                    Some(Data::Brain(state))
                        if state.activity() == BrainActivity::WaitingForModel =>
                    {
                        Some(state)
                    }
                    _ => None,
                };
            }
        }
        Ok::<_, Failure>(told.unwrap_or_default())
    });
    let told = match found.await {
        Ok(told) => told?,
        Err(_) => return Err(Failure("no event says that the brain waits".to_owned())),
    };
    ensure(waits(&told), format!("the event says {told:?}"))?;
    let brains = place.status().await?.brains;
    ensure(
        brains.iter().any(waits),
        format!("the status says {brains:?}"),
    )
}

async fn events(subject: Subject) -> Outcome {
    let mut place = Place::new(subject).await?;
    let mut host = place.host().await?;
    host.say(say("k", "one")).await?;
    let last = place.status().await?.last_event;
    let all = place.events(0, usize::try_from(last)?).await?;
    let ids: Vec<_> = all.iter().map(|event| event.id).collect();
    ensure(
        ids.iter().copied().eq(1..=last),
        format!("the numbers are {ids:?}"),
    )?;
    place.restart().await?;
    let some = place.events(last - 1, 1).await?;
    ensure(
        some.first() == all.last(),
        "after a restart the event is another",
    )?;
    let request = ReadEventsRequest {
        after: 1_000_000,
        types: Vec::new(),
    };
    let mut stream = place.host().await?.read_events(request).await?.into_inner();
    let first = stream.message().await?.and_then(|next| next.message);
    ensure(
        matches!(
            &first,
            Some(read_events_response::Message::Expired(expired)) if expired.status.is_some()
        ),
        format!("for a cursor that never was it gives {first:?}"),
    )
}

async fn forgets(subject: Subject) -> Outcome {
    let place = Place::new(subject).await?;
    let (mut mind, desk, key) = place.sent().await?;
    desk.report(&key, 1, Report::Ended(done()));
    mind.end_of(&key).await?;
    let written = mind.write("ended", &[], &[&key]).await?;
    ensure(
        written.is_ok(),
        format!("the write was refused: {written:?}"),
    )?;
    let forget = |message: &FromCore| match message {
        FromCore::ForgetActions(forget) if forget.repeat_keys.contains(&key) => Some(()),
        _ => None,
    };
    desk.hears("a ForgetActions", forget).await?;
    // It was not answered, so it comes again.
    place.lose(&desk);
    let (desk, _) = place.desk().await?;
    desk.hears("a ForgetActions once more", forget).await?;
    desk.tell(ToCore::ActionsForgotten(ActionsForgotten {
        unit: DESK.to_owned(),
        repeat_keys: vec![key.clone()],
    }));
    Ok(())
}
