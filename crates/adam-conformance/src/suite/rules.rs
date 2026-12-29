//! What a core refuses, and what it takes: the cases of `cases/core.json`, and the few rules that need
//! more than one message.

use std::sync::PoisonError;
use std::time::Duration;

use adam_contract::DESCRIPTORS;
use adam_contract::body::v1alpha1::{
    Brain, Plugin, SayRequest, Spec, event::Data, plugin::Role as SpecRole,
};
use adam_contract::core::v1alpha1::{
    ActionContent, Device, End, EndReason, Identity, KindVersion, Outcome,
};
use adam_contract::launcher::v1alpha1::core_to_launcher::Request;
use adam_contract::plugin::v1alpha1::{
    AskAction, CancelAction, DeviceOffer, Hello, PluginToCore, Reach, Refusal, RegisterUnit, Role,
    UnitRefusal, WithdrawUnit, action_report::Report, action_state::State,
    core_to_plugin::Message as FromCore, open_answer::Answer, plugin_to_core::Message as ToCore,
};
use adam_contract::text::v1alpha1::{Attachment, Heard, Say};
use adam_sdk::session::CONTRACT;
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, SerializeOptions};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use tonic::Code;

use crate::outside;
use crate::suite::body::{BRAIN, COMMAND, DESK, Mind, Place, Side};
use crate::suite::mail::SOON;
use crate::suite::{Check, Failure, Outcome as Checked, Subject, ensure};

const CASES: &str = include_str!("../../cases/core.json");
const MARK: &str = "the-mark-of-the-desk";

/// The checks: one for each case, and the rules below.
pub fn checks() -> Vec<Check> {
    let mut checks = vec![
        Check::new(
            "an answer for another sending, or an empty one, leaves the action open",
            wrong_answers,
        ),
        Check::new(
            "a launcher that is started anew is asked again how far a unit reaches",
            asked_again,
        ),
        Check::new(
            "a unit that the launcher does not allow any more is taken out",
            taken_out,
        ),
        Check::new(
            "a unit outside a box is refused when the launcher gives no lock for it",
            needs_lock,
        ),
        Check::new(
            "a unit outside a box has its lock for as long as it is registered",
            has_lock,
        ),
        Check::new("a plugin runs when it was welcomed, and not before", runs),
        Check::new(
            "a unit is registered when the launcher dies in place of its answer",
            waits_for_launcher,
        ),
        Check::new(
            "a brain cancels, asks for and settles only its own actions",
            only_its_own,
        ),
        Check::new(
            "an answer to the halt before is none to this one",
            old_halt_done,
        ),
        Check::new(
            "a plugin that answers pings that nobody sent is ended",
            wrong_pongs,
        ),
        Check::new("a plugin has 10 s for its hello", late_hello),
    ];
    match serde_json::from_str::<Vec<Case>>(CASES) {
        Ok(cases) => checks.extend(cases.into_iter().map(Case::check)),
        // A file that cannot be read is a check that fails, and not a suite with less in it.
        Err(error) => {
            let problem = error.to_string();
            checks.push(Check::new("the cases can be read", move |_| {
                let problem = problem.clone();
                async move { Err(Failure(problem)) }
            }));
        }
    }
    checks
}

/// A number of bytes, where the bytes do not matter.
fn text(bytes: usize) -> String {
    "a".repeat(bytes)
}

fn unhex(text: &str) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    for at in (0..text.len()).step_by(2) {
        let pair = text.get(at..at + 2).ok_or("half a byte")?;
        bytes.push(u8::from_str_radix(pair, 16)?);
    }
    Ok(bytes)
}

/// Reads a message of the contracts from its JSON.
fn message<M: Message + Default>(name: &str, value: impl Into<Value>) -> Result<M, Failure> {
    let pool = DescriptorPool::decode(DESCRIPTORS)?;
    let form = pool
        .get_message_by_name(name)
        .ok_or_else(|| Failure(format!("there is no {name}")))?;
    let read = DynamicMessage::deserialize(form, value.into())?;
    Ok(M::decode(read.encode_to_vec().as_slice())?)
}

/// A case of the file. What is left is of its rule.
#[derive(Clone, Deserialize)]
struct Case {
    rule: String,
    name: String,
    want: String,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Case {
    fn check(self) -> Check {
        let name = format!("{}: {} -> {}", self.rule, self.name, self.want);
        Check::new(name, move |subject| self.clone().run(subject))
    }

    async fn run(self, subject: Subject) -> Checked {
        let came = match self.rule.as_str() {
            "spec" => self.read::<SpecCase>()?.run(subject).await?,
            "host" => self.read::<HostCase>()?.run(subject).await?,
            "action" => self.read::<ActionCase>()?.run(subject).await?,
            "say" => self.read::<SayCase>()?.run(subject).await?,
            "unit" => self.read::<UnitCase>()?.run(subject).await?,
            "end" => self.read::<EndCase>()?.run(subject).await?,
            "message" => self.read::<MessageCase>()?.run(subject).await?,
            other => return Err(Failure(format!("there is no rule `{other}`"))),
        };
        ensure(came == self.want, format!("it was: {came}"))
    }

    fn read<T: DeserializeOwned>(&self) -> Result<T, Failure> {
        Ok(serde_json::from_value(Value::Object(self.rest.clone()))?)
    }
}

/// Puts a value at a path such as `/plugins/1/name`. What is missing on the way is made.
fn put(into: &mut Value, path: &str, value: Value) -> Checked {
    let mut at = into;
    for part in path.split('/').skip(1) {
        at = match part.parse::<usize>() {
            Ok(number) => {
                if at.is_null() {
                    *at = Value::Array(Vec::new());
                }
                let list = at.as_array_mut().ok_or("the path meets no list")?;
                if list.len() == number {
                    list.push(Value::Null);
                }
                list.get_mut(number).ok_or("the path leaves a gap")?
            }
            Err(_) => {
                if at.is_null() {
                    *at = Value::Object(Map::new());
                }
                let fields = at.as_object_mut().ok_or("the path meets no message")?;
                fields.entry(part).or_insert(Value::Null)
            }
        };
    }
    *at = value;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpecCase {
    #[serde(default)]
    set: Map<String, Value>,
    #[serde(default)]
    names: String,
}

impl SpecCase {
    async fn run(self, subject: Subject) -> Result<String, Failure> {
        let place = Place::bare(subject).await?;
        let pool = DescriptorPool::decode(DESCRIPTORS)?;
        let form = pool
            .get_message_by_name("adam.body.v1alpha1.Spec")
            .ok_or("there is no Spec")?;
        let spec = DynamicMessage::decode(form, place.spec()?.encode_to_vec().as_slice())?;
        let options = SerializeOptions::new().use_proto_field_name(true);
        let mut spec = spec.serialize_with_options(serde_json::value::Serializer, &options)?;
        for (path, mut value) in self.set {
            let like = value
                .as_object_mut()
                .and_then(|fields| fields.remove("like"));
            if let Some(like) = like {
                let program = spec.pointer(&format!("/plugins/{like}/program"));
                let program = program.cloned().ok_or("no plugin to be like")?;
                put(&mut value, "/program", program)?;
            }
            put(&mut spec, &path, value)?;
        }
        let spec: Spec = message("adam.body.v1alpha1.Spec", spec)?;
        match place.configure(spec.encode_to_vec(), 0).await {
            Ok(_) => Ok("taken".to_owned()),
            Err(status) if status.code() == Code::InvalidArgument => {
                ensure(
                    status.message().contains(&self.names),
                    format!("the reason does not name it: {}", status.message()),
                )?;
                Ok("refused".to_owned())
            }
            Err(status) => Ok(status.to_string()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostCase {
    #[serde(default)]
    text_bytes: usize,
    #[serde(default)]
    attachments: usize,
    #[serde(default)]
    data_bytes: usize,
    #[serde(default)]
    media_type_bytes: usize,
    #[serde(default)]
    name_bytes: usize,
}

impl HostCase {
    async fn run(self, subject: Subject) -> Result<String, Failure> {
        let place = Place::new(subject).await?;
        let attachment = Attachment {
            media_type: text(self.media_type_bytes),
            name: text(self.name_bytes),
            data: text(self.data_bytes).into(),
        };
        let request = SayRequest {
            key: "one".to_owned(),
            brain: String::new(),
            source: "person".to_owned(),
            heard: Some(Heard {
                text: text(self.text_bytes),
                attachments: vec![attachment; self.attachments],
            }),
        };
        match place.host().await?.say(request).await {
            Ok(_) => Ok("taken".to_owned()),
            Err(status) if status.code() == Code::InvalidArgument => Ok("refused".to_owned()),
            Err(status) => Ok(status.to_string()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionCase {
    run_id: Option<String>,
    repeat_key: Option<String>,
    device_number: Option<u64>,
    device: Option<String>,
    epoch: Option<u64>,
    r#type: Option<String>,
    valid_for_ms: Option<u32>,
}

fn answered(answer: Result<u32, Refusal>) -> String {
    match answer {
        Ok(_) => "accepted".to_owned(),
        Err(refusal) => refusal.as_str_name().to_owned(),
    }
}

impl ActionCase {
    async fn run(self, subject: Subject) -> Result<String, Failure> {
        let place = Place::new(subject).await?;
        let (desk, _) = place.desk().await?;
        let mind = place.mind().await?;
        let device = mind.device(COMMAND).await?;
        let mut send = mind.action(&device, &mind.key("a"), "true");
        let mut content = ActionContent::decode(send.content.clone())?;
        content.device = self.device.unwrap_or(content.device);
        content.r#type = self.r#type.unwrap_or(content.r#type);
        send.content = content.encode_to_vec().into();
        send.run_id = self.run_id.unwrap_or(send.run_id);
        send.device_number = self.device_number.unwrap_or(send.device_number);
        send.epoch = self.epoch.unwrap_or(send.epoch);
        send.valid_for_ms = self.valid_for_ms.unwrap_or(send.valid_for_ms);
        if let Some(key) = self.repeat_key {
            send.repeat_key = key.replace("{prefix}", &mind.prefix);
        }
        let key = send.repeat_key.clone();
        let answer = mind.send(send).await?;
        // What was refused is not sent: the next one is the first that the connection gets.
        let next = mind.key("next");
        mind.sends(mind.action(&device, &next, "true")).await?;
        let first = desk.act().await?.envelope.unwrap_or_default().repeat_key;
        ensure(
            first == if answer.is_ok() { key } else { next },
            format!("the connection got {first} first"),
        )?;
        Ok(answered(answer))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SayCase {
    arguments: Value,
    #[serde(default)]
    extra: String,
    #[serde(default)]
    text_bytes: usize,
    #[serde(default)]
    answers: u64,
}

impl SayCase {
    async fn run(self, subject: Subject) -> Result<String, Failure> {
        let place = Place::new(subject).await?;
        let mind = place.mind().await?;
        let device = mind.device("host.text").await?;
        let mut say: Say = message("adam.text.v1alpha1.Say", self.arguments)?;
        if self.text_bytes > 0 {
            say.text = text(self.text_bytes);
        }
        if self.answers > 0 {
            say.answers = (1..=self.answers).collect();
        }
        let key = mind.key("a");
        let mut send = mind.action_of(&device, &key, "say", &say);
        let mut content = ActionContent::decode(send.content.clone())?;
        let mut arguments = content.arguments.to_vec();
        arguments.extend(unhex(&self.extra)?);
        content.arguments = arguments.into();
        send.content = content.encode_to_vec().into();
        mind.sends(send).await?;
        let end = mind.end_of(&key).await?;
        Ok(match (end.outcome(), end.reason().as_str_name()) {
            (Outcome::Done, _) => "done".to_owned(),
            (Outcome::Failed, "END_REASON_INVALID") => "invalid".to_owned(),
            (outcome, reason) => format!("{} {reason}", outcome.as_str_name()),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitCase {
    mark_bytes: usize,
    unit: Option<String>,
    device: Option<String>,
    reach: Option<String>,
}

pub(super) fn unit_of(devices: Vec<DeviceOffer>, mark: String, reach: Reach) -> RegisterUnit {
    RegisterUnit {
        unit: DESK.to_owned(),
        identity: Some(Identity {
            own: String::new(),
            mark: mark.into(),
        }),
        devices,
        reach: reach.into(),
    }
}

pub(super) fn all_kinds(place: &Place) -> Vec<KindVersion> {
    place.kinds.values().cloned().collect()
}

fn registered(answer: Result<Vec<u64>, UnitRefusal>) -> String {
    match answer {
        Ok(_) => "registered".to_owned(),
        Err(refusal) => refusal.as_str_name().to_owned(),
    }
}

impl UnitCase {
    async fn run(self, subject: Subject) -> Result<String, Failure> {
        let place = Place::new(subject).await?;
        let desk = place.side(DESK).await?;
        desk.greet(Role::Connection, all_kinds(&place)).await?;
        let mut unit = unit_of(place.command(), text(self.mark_bytes), Reach::InBox);
        unit.unit = self.unit.unwrap_or(unit.unit);
        if let (Some(name), Some(device)) = (self.device, unit.devices.first_mut()) {
            device.name = name;
        }
        if let Some(reach) = self.reach {
            let reach = Reach::from_str_name(&reach).ok_or("there is no such reach")?;
            unit.reach = reach.into();
        }
        desk.tell(ToCore::RegisterUnit(unit));
        Ok(registered(desk.registered().await?))
    }
}

/// Waits until the core has asked for the end of a plugin, and looks at the reason it shows.
pub(super) async fn is_ended(place: &Place, side: &Side) -> Checked {
    place
        .asked
        .wait("an EndPlugin", |request| match request {
            Request::EndPlugin(end) if end.instance == side.instance => Some(()),
            _ => None,
        })
        .await?;
    let told = tokio::time::timeout(SOON, async {
        for count in 1.. {
            let last = place.events(0, count).await?.pop().and_then(|e| e.data);
            if let Some(Data::Plugin(state)) = last
                && state.plugin == side.name
                && !state.running
            {
                return ensure(!state.reason.is_empty(), "it was ended without a reason");
            }
        }
        Ok(())
    });
    told.await
        .unwrap_or_else(|_| Err(Failure("nobody can see that it was ended".to_owned())))
}

const ENDS: &str = "ends the plugin";
const UNCERTAIN_AND_ENDS: &str = "uncertain, and ends the plugin";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndCase {
    how: String,
    end: Value,
    #[serde(default)]
    detail_bytes: usize,
}

impl EndCase {
    async fn run(self, subject: Subject) -> Result<String, Failure> {
        let mut place = Place::new(subject).await?;
        let (mut mind, mut desk, key) = place.sent().await?;
        let mut end: End = message("adam.core.v1alpha1.End", self.end)?;
        end.detail = text(self.detail_bytes).into();
        if self.how == "answer" {
            place.restart().await?;
            mind = place.mind().await?;
            let (again, asked) = place.desk().await?;
            ensure(asked.len() == 1, "the core does not ask for the action")?;
            desk = again;
            desk.answer(&key, 1, Answer::Ended(end.clone()));
        } else {
            desk.report(&key, 1, Report::Ended(end.clone()));
        }
        // An answer comes again after each start, so the core cannot wait for a right one.
        let cannot_tell = |came: &End| {
            self.how == "answer"
                && came.outcome() == Outcome::Uncertain
                && came.reason() == EndReason::Unknown
        };
        let ended = is_ended(&place, &desk);
        tokio::pin!(ended);
        tokio::select! {
            came = mind.end_of(&key) => {
                let came = came?;
                if came.outcome == end.outcome && came.reason == end.reason {
                    return Ok("passed on".to_owned());
                }
                let got = format!("the brain got {:?}, {:?}", came.outcome(), came.reason());
                ensure(cannot_tell(&came), got)?;
                ended.await?;
                Ok(UNCERTAIN_AND_ENDS.to_owned())
            }
            stopped = &mut ended => {
                stopped?;
                if self.how != "answer" {
                    return Ok(ENDS.to_owned());
                }
                let came = mind.end_of(&key).await?;
                let got = format!("the brain got {:?}, {:?}", came.outcome(), came.reason());
                ensure(cannot_tell(&came), got)?;
                Ok(UNCERTAIN_AND_ENDS.to_owned())
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageCase {
    from: String,
    hello: bool,
    /// It is sent on the halt socket.
    #[serde(default)]
    halt: bool,
    send: Value,
}

impl MessageCase {
    async fn run(self, subject: Subject) -> Result<String, Failure> {
        let place = Place::new(subject).await?;
        let side = place.side(&self.from).await?;
        let is_brain = self.from == BRAIN;
        if self.hello {
            let role = if is_brain {
                Role::Brain
            } else {
                Role::Connection
            };
            side.greet(role, all_kinds(&place)).await?;
        }
        if self.halt {
            side.tell_halt(message("adam.plugin.v1alpha1.HaltToCore", self.send)?);
            // Nothing can be asked after it: the main socket has no order with this one. A core ends
            // a plugin without a Hello after 10 s anyway, so the wait is shorter than that.
            return tokio::select! {
                ended = is_ended(&place, &side) => ended.map(|()| ENDS.to_owned()),
                () = tokio::time::sleep(Duration::from_secs(5)) => Ok("taken".to_owned()),
            };
        }
        let sent: PluginToCore = message("adam.plugin.v1alpha1.PluginToCore", self.send)?;
        side.tell(sent.message.ok_or("the case sends nothing")?);
        // The core answers this one only when it still takes what the plugin says.
        let answered = async {
            if is_brain {
                side.tell(ToCore::AskAction(AskAction {
                    repeat_key: "none".to_owned(),
                    output_from: 0,
                }));
                side.hears("an answer", |message| {
                    matches!(message, FromCore::ActionState(_)).then_some(())
                })
                .await
            } else {
                side.offer(place.command(), MARK);
                side.registered().await.map(|_| ())
            }
        };
        tokio::select! {
            ended = is_ended(&place, &side) => ended.map(|()| ENDS.to_owned()),
            answered = answered => answered.map(|()| "taken".to_owned()),
        }
    }
}

async fn wrong_answers(subject: Subject) -> Checked {
    let mut place = Place::new(subject).await?;
    let (_, _, key) = place.sent().await?;
    place.restart().await?;
    let mind = place.mind().await?;
    let (desk, _) = place.desk().await?;
    let done = End {
        outcome: Outcome::Done.into(),
        ..End::default()
    };
    desk.answer(&key, 99, Answer::Ended(done.clone()));
    desk.tell(ToCore::OpenAnswer(
        adam_contract::plugin::v1alpha1::OpenAnswer {
            repeat_key: key.clone(),
            sending: 1,
            answer: None,
        },
    ));
    // What is registered twice was read after the two answers.
    desk.offer(place.command(), MARK);
    let numbers = desk.registered().await?;
    ensure(numbers.is_ok(), "the unit was refused")?;
    let asked = desk.asked().await?;
    ensure(
        matches!(asked.as_slice(), [one] if one.repeat_key == key && one.sending == 1),
        format!("it asks for {asked:?}"),
    )?;
    let state = mind.state_of(&key).await?;
    ensure(
        matches!(state, State::NotKnownYet(_)),
        format!("the action is {state:?}"),
    )?;
    let devices = mind.side.mail.all();
    let usable = devices.iter().any(|message| match &message.message {
        Some(FromCore::DeviceList(list)) => list
            .devices
            .iter()
            .any(|d| d.name == COMMAND && d.reachable),
        _ => false,
    });
    ensure(!usable, "the unit may be used before it has answered")?;
    desk.answer(&key, 1, Answer::Ended(done));
    let end = mind.end_of(&key).await?;
    ensure(end.outcome() == Outcome::Done, "the right answer is lost")
}

/// The connection, registered as one that acts on this machine, beside a brain that has caught up.
pub(super) async fn wide(place: &Place) -> Result<(Side, Mind, Device), Failure> {
    let desk = place.side(DESK).await?;
    desk.greet(Role::Connection, all_kinds(place)).await?;
    let unit = unit_of(place.command(), MARK.to_owned(), Reach::ThisMachine);
    desk.tell(ToCore::RegisterUnit(unit));
    ensure(desk.registered().await?.is_ok(), "the unit was refused")?;
    checked(place).await?;
    let mind = place.mind().await?;
    let device = mind.device(COMMAND).await?;
    Ok((desk, mind, device))
}

/// The next CheckUnit for the desk. It has to say that the unit acts on this machine.
pub(super) async fn checked(place: &Place) -> Checked {
    let reach = place
        .asked
        .wait("a CheckUnit", |request| match request {
            Request::CheckUnit(check) if check.unit == DESK => Some(check.reach()),
            _ => None,
        })
        .await?;
    ensure(
        reach == Reach::ThisMachine,
        format!("the launcher is asked for {reach:?}"),
    )
}

async fn asked_again(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    let (_desk, mind, device) = wide(&place).await?;
    place.cut.notify_one();
    checked(&place).await?;
    // It was allowed, so it is as before.
    let send = mind.action(&device, &mind.key("a"), "true");
    let answer = mind.send(send).await?;
    ensure(answer.is_ok(), format!("the action: {}", answered(answer)))
}

async fn taken_out(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    let (desk, mind, device) = wide(&place).await?;
    *place.allows.lock().unwrap_or_else(PoisonError::into_inner) = false;
    place.cut.notify_one();
    checked(&place).await?;
    desk.hears("a UnitTakenOut", |message| match message {
        FromCore::UnitTakenOut(taken) if taken.unit == DESK => Some(()),
        _ => None,
    })
    .await?;
    let send = mind.action(&device, &mind.key("a"), "true");
    let answer = mind.send(send).await?;
    ensure(
        answer == Err(Refusal::Gone),
        format!("the action: {}", answered(answer)),
    )
}

async fn needs_lock(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    *place.lends.lock().unwrap_or_else(PoisonError::into_inner) = false;
    let desk = place.side(DESK).await?;
    desk.greet(Role::Connection, all_kinds(&place)).await?;
    // The control: one in a box needs none.
    for (reach, allowed) in [(Reach::InBox, true), (Reach::ThisMachine, false)] {
        let unit = unit_of(place.command(), MARK.to_owned(), reach);
        desk.tell(ToCore::RegisterUnit(unit));
        let answer = desk.registered().await?;
        ensure(
            answer.is_ok() == allowed,
            format!("{reach:?}: {}", registered(answer)),
        )?;
    }
    Ok(())
}

async fn has_lock(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    let (desk, _mind, _device) = wide(&place).await?;
    let lock = place.outside();
    ensure(!outside::is_free(&lock)?, "the core did not keep the lock")?;
    desk.tell(ToCore::WithdrawUnit(WithdrawUnit {
        unit: DESK.to_owned(),
        reason: String::new(),
    }));
    let given_up = tokio::time::timeout(SOON, async {
        while !outside::is_free(&lock)? {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok::<_, Failure>(())
    });
    given_up
        .await
        .map_err(|_| Failure("the core keeps the lock of a unit that is gone".to_owned()))?
}

async fn runs(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    let is_running = async |name: &str| -> Result<(bool, String), Failure> {
        let status = place.status().await?;
        let state = status.plugins.into_iter().find(|p| p.plugin == name);
        Ok(state.map_or((false, String::new()), |p| (p.running, p.reason)))
    };
    let desk = place.side(DESK).await?;
    ensure(!is_running(DESK).await?.0, "it runs before its hello")?;
    desk.greet(Role::Connection, Vec::new()).await?;
    ensure(
        is_running(DESK).await?.0,
        "it was welcomed and does not run",
    )?;
    let mind = place.side(BRAIN).await?;
    mind.tell(ToCore::Hello(Hello {
        contract: format!("{CONTRACT}.other"),
        role: Role::Brain.into(),
        ..Hello::default()
    }));
    mind.hears("a HelloRefused", |message| {
        matches!(message, FromCore::HelloRefused(_)).then_some(())
    })
    .await?;
    let (running, reason) = is_running(BRAIN).await?;
    ensure(!running, format!("it was refused and runs ({reason})"))
}

async fn waits_for_launcher(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    let desk = place.side(DESK).await?;
    let kinds = all_kinds(&place);
    desk.greet(Role::Connection, kinds).await?;
    *place.dies.lock().unwrap_or_else(PoisonError::into_inner) = true;
    desk.offer(place.command(), MARK);
    let answer = desk.registered().await?;
    ensure(answer.is_ok(), registered(answer))
}

async fn old_halt_done(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    let (desk, _) = place.desk().await?;
    let mind = place.mind().await?;
    *desk.behind.lock().unwrap_or_else(PoisonError::into_inner) = 1;
    place.halt().await?;
    is_ended(&place, &desk).await?;
    ensure(
        !was_ended(&place, &mind.side),
        "the one that answered this halt is ended too",
    )
}

fn was_ended(place: &Place, side: &Side) -> bool {
    let ended = place.asked.take(|request| match request {
        Request::EndPlugin(end) if end.instance == side.instance => Some(()),
        _ => None,
    });
    ended.is_some()
}

async fn only_its_own(subject: Subject) -> Checked {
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
    let (mut mind, desk, key) = place.sent().await?;
    let mut other = place.mind_of("other").await?;
    let cancel = |of: &Mind| {
        let repeat_key = key.clone();
        of.side
            .tell(ToCore::CancelAction(CancelAction { repeat_key }));
    };
    cancel(&other);
    let state = other.state_of(&key).await?;
    ensure(
        matches!(state, State::NotStarted(_)),
        format!("another brain is told {state:?}"),
    )?;
    // The core has read the cancel by now, and what it made of it comes before this.
    desk.offer(place.command(), MARK);
    ensure(desk.registered().await?.is_ok(), "the unit was refused")?;
    let stopped = desk
        .mail
        .take(|message| matches!(message.message, Some(FromCore::CancelSending(_))).then_some(()));
    ensure(stopped.is_none(), "another brain has stopped the action")?;
    desk.asked().await?;
    cancel(&mind);
    desk.stop_of(&key).await?;

    let end = End {
        outcome: Outcome::Cancelled.into(),
        ..End::default()
    };
    desk.report(&key, 1, Report::Ended(end));
    mind.end_of(&key).await?;
    let settled = other.write("settled", &[], &[&key]).await?;
    let state = mind.state_of(&key).await?;
    ensure(
        matches!(state, State::Ended(_)),
        format!("another brain settles it ({settled:?}), and then it is {state:?}"),
    )?;
    let own = mind.write("settled", &[], &[&key]).await?;
    ensure(own.is_ok(), format!("its own is refused: {own:?}"))?;
    desk.hears("a ForgetActions", |message| match message {
        FromCore::ForgetActions(forget) if forget.repeat_keys == [key.as_str()] => Some(()),
        _ => None,
    })
    .await
}

async fn wrong_pongs(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    let desk = place.side(DESK).await?;
    *desk.pongs.lock().unwrap_or_else(PoisonError::into_inner) = 999_999;
    desk.greet(Role::Connection, Vec::new()).await?;
    let mind = place.mind().await?;
    is_ended(&place, &desk).await?;
    ensure(
        !was_ended(&place, &mind.side),
        "the one that answers rightly is ended too",
    )
}

async fn late_hello(subject: Subject) -> Checked {
    let place = Place::new(subject).await?;
    let desk = place.side(DESK).await?;
    // It may take nearly all of its time.
    tokio::time::sleep(Duration::from_millis(9500)).await;
    let ended = place
        .asked
        .take(|request| matches!(request, Request::EndPlugin(_)).then_some(()));
    ensure(ended.is_none(), "a plugin was ended before 10 s")?;
    is_ended(&place, &desk).await
}
