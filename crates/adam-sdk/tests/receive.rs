//! The cases that the Go SDK passes too.

use std::collections::HashSet;
use std::error::Error;
use std::sync::Arc;

use adam_contract::core::v1alpha1::{ActionContent, End, EndReason, Outcome, Piece};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{Act, Envelope, Release, TakePiece, action_report::Report};
use adam_sdk::receive::{Cut, Receiver};
use prost::Message;
use prost_reflect::{DynamicMessage, Value};
use serde::Deserialize;

const ARM: &[u8] = include_bytes!("../../../pkg/sdk/receive/testdata/arm.binpb");

#[derive(Deserialize)]
struct Case {
    name: String,
    kind: String,
    r#type: String,
    arguments: serde_json::Value,
    #[serde(default)]
    extra: String,
    #[serde(default = "once")]
    repeat: usize,
    #[serde(default)]
    content_extra: String,
    #[serde(default = "run")]
    run_id: String,
    #[serde(default = "one")]
    device_number: u64,
    #[serde(default = "device")]
    device: String,
    #[serde(default = "epoch")]
    epoch: u64,
    #[serde(default)]
    halted: u64,
    #[serde(default)]
    released: u64,
    #[serde(default)]
    released_early: u64,
    #[serde(default = "expires")]
    expires_ns: i64,
    #[serde(default)]
    observation: u64,
    /// The first and the last event that hold, of the device `seen_on`.
    seen: Option<(u64, u64)>,
    #[serde(default = "one")]
    seen_on: u64,
    #[serde(default)]
    taken: bool,
    #[serde(default = "key")]
    repeat_key: String,
    #[serde(default = "sending")]
    sending: u32,
    want: String,
}

fn run() -> String {
    "run".to_owned()
}
fn one() -> u64 {
    1
}
fn device() -> String {
    "desk.device".to_owned()
}
fn epoch() -> u64 {
    5
}
fn expires() -> i64 {
    2000
}
fn key() -> String {
    "k-1".to_owned()
}
fn once() -> usize {
    1
}
fn sending() -> u32 {
    1
}

fn unhex(text: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect()
}

fn decide(case: Case, packages: &[Arc<Package>]) -> Result<String, Box<dyn Error>> {
    let package = packages
        .iter()
        .find(|package| package.version.name == case.kind)
        .ok_or("no such kind")?;
    let mut arguments = match package.actions.get(&case.r#type) {
        Some(action) if !case.arguments.is_null() => {
            DynamicMessage::deserialize(action.arguments.clone(), case.arguments)?.encode_to_vec()
        }
        _ => Vec::new(),
    };
    arguments.extend(unhex(&case.extra)?.repeat(case.repeat));
    let content = ActionContent {
        device: case.device,
        r#type: case.r#type,
        arguments: arguments.into(),
        observation: case.observation,
    };
    let mut content = content.encode_to_vec();
    content.extend(unhex(&case.content_extra)?);
    let act = Act {
        content: content.into(),
        envelope: Some(Envelope {
            run_id: case.run_id,
            device_number: case.device_number,
            epoch: case.epoch,
            expires_ns: case.expires_ns,
            repeat_key: case.repeat_key.clone(),
            sending: case.sending,
        }),
    };
    let mut receiver = Receiver::new("run");
    receiver.release(&release(1, case.released_early));
    receiver.add(1, "desk.device", Arc::clone(package), 5);
    receiver.add(3, "desk.screen", Arc::clone(package), 5);
    receiver.seen_on(1, case.seen_on);
    if let Some((since, last)) = case.seen {
        receiver.holds(case.seen_on, since, last);
    }
    if case.taken {
        receiver.taken(&HashSet::from([1]));
    }
    receiver.halt(case.halted);
    receiver.release(&release(1, case.released));
    let report = match receiver.check(&act, 1000) {
        Ok(_) => return Ok("taken".to_owned()),
        Err(report) => report,
    };
    assert_eq!(report.repeat_key, case.repeat_key, "{}", case.name);
    assert_eq!(report.sending, case.sending, "{}", case.name);
    let said = match report.report {
        Some(Report::NotStarted(_)) => "not started",
        Some(Report::Ended(end)) => match (end.outcome(), end.reason()) {
            (Outcome::Expired, EndReason::Unspecified) => "expired",
            (Outcome::Gone, EndReason::Unspecified) => "gone",
            (Outcome::Failed, EndReason::Invalid) => "invalid",
            (Outcome::Cancelled, EndReason::Halt) => "halted",
            (Outcome::Failed, EndReason::Stale) => "stale",
            (Outcome::Failed, EndReason::Taken) => "a person's",
            _ => "another end",
        },
        _ => "another report",
    };
    Ok(said.to_owned())
}

#[test]
fn every_case_is_decided_as_the_file_says() -> Result<(), Box<dyn Error>> {
    let mut packages: Vec<_> = Package::common()?.into_iter().map(Arc::new).collect();
    packages.push(Arc::new(Package::parse(ARM)?));
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../../../pkg/sdk/receive/testdata/cases.json"))?;
    assert!(!cases.is_empty());
    for case in cases {
        let (name, want) = (case.name.clone(), case.want.clone());
        assert_eq!(decide(case, &packages)?, want, "{name}");
    }
    Ok(())
}

#[derive(Deserialize)]
struct Flow {
    name: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    r#do: String,
    #[serde(default = "follow")]
    r#type: String,
    #[serde(default = "step")]
    step: u32,
    #[serde(default = "one")]
    device_number: u64,
    #[serde(default = "epoch")]
    epoch: u64,
    #[serde(default = "sending")]
    sending: u32,
    #[serde(default)]
    position: u64,
    #[serde(default)]
    to: u64,
    #[serde(default)]
    angles: Vec<i32>,
    #[serde(default)]
    extra: String,
    #[serde(default = "once")]
    repeat: usize,
    #[serde(default)]
    last: bool,
    want: String,
}

fn release(number: u64, epoch: u64) -> Release {
    Release {
        device_numbers: vec![number],
        epoch,
        handed_over: false,
    }
}

fn follow() -> String {
    "follow".to_owned()
}
fn step() -> u32 {
    20
}

const NOTHING: &str = "nothing";

fn name_of(end: &End) -> String {
    let name = match (end.outcome(), end.reason()) {
        (Outcome::Failed, EndReason::Invalid) => "invalid",
        (Outcome::Cancelled, EndReason::Halt) => "halted",
        (Outcome::Cancelled, EndReason::Cancel) => "cancelled",
        (Outcome::Cancelled, EndReason::SenderGone) => "sender gone",
        _ => "another end",
    };
    match end.position {
        Some(position) => format!("{name} at {position}"),
        None => name.to_owned(),
    }
}

fn name_of_cuts<'a>(cuts: impl IntoIterator<Item = &'a Cut>) -> String {
    let names: Vec<_> = cuts.into_iter().map(|cut| name_of(&cut.end)).collect();
    if names.is_empty() {
        return NOTHING.to_owned();
    }
    names.join(", ")
}

fn act_of(step: &Step, arm: &Package) -> Result<Act, Box<dyn Error>> {
    let action = arm.actions.get(&step.r#type).ok_or("no such action")?;
    let mut arguments = DynamicMessage::new(action.arguments.clone());
    if step.r#type == follow() {
        arguments.set_field_by_name("step", Value::U32(step.step));
    }
    let content = ActionContent {
        device: "desk.arm".to_owned(),
        r#type: step.r#type.clone(),
        arguments: arguments.encode_to_vec().into(),
        observation: 0,
    };
    Ok(Act {
        content: content.encode_to_vec().into(),
        envelope: Some(Envelope {
            run_id: run(),
            device_number: step.device_number,
            epoch: step.epoch,
            expires_ns: expires(),
            repeat_key: key(),
            sending: step.sending,
        }),
    })
}

fn piece_of(step: &Step, arm: &Package) -> Result<Piece, Box<dyn Error>> {
    let action = arm.actions.get("follow").ok_or("no such action")?;
    let mut data = DynamicMessage::new(action.piece.clone().ok_or("it takes no pieces")?);
    if !step.angles.is_empty() {
        let angles = step.angles.iter().map(|&angle| Value::I32(angle)).collect();
        data.set_field_by_name("angles", Value::List(angles));
    }
    let mut data = data.encode_to_vec();
    data.extend(unhex(&step.extra)?.repeat(step.repeat));
    Ok(Piece {
        position: step.position,
        next_position: step.to,
        data: data.into(),
        last: step.last,
    })
}

fn does(receiver: &mut Receiver, step: &Step, arm: &Package) -> Result<String, Box<dyn Error>> {
    let said = match step.r#do.as_str() {
        "act" => match receiver.check(&act_of(step, arm)?, 1000) {
            Ok(_) => "taken".to_owned(),
            Err(report) => match report.report {
                Some(Report::Ended(end)) => name_of(&end),
                _ => "another report".to_owned(),
            },
        },
        "piece" | "no piece" => {
            let there = step.r#do == "piece";
            let piece = there.then(|| piece_of(step, arm)).transpose()?;
            let take = TakePiece {
                repeat_key: key(),
                sending: step.sending,
                piece: piece.clone(),
            };
            match receiver.check_piece(&take) {
                Some(Ok(passed)) => {
                    let sent = piece.ok_or("a piece that was not there passed")?;
                    assert_eq!(passed.repeat_key, key());
                    assert_eq!(
                        (passed.sending, passed.position, passed.next_position),
                        (step.sending, sent.position, sent.next_position)
                    );
                    assert_eq!((passed.data, passed.last), (sent.data, sent.last));
                    "taken".to_owned()
                }
                Some(Err(cut)) => name_of_cuts([&cut]),
                None => NOTHING.to_owned(),
            }
        }
        "pieces" => {
            for position in step.position..step.to {
                let one = TakePiece {
                    repeat_key: key(),
                    sending: step.sending,
                    piece: Some(Piece {
                        position,
                        next_position: position + 1,
                        data: vec![0x0a, 1, 2].into(),
                        last: false,
                    }),
                };
                assert!(matches!(receiver.check_piece(&one), Some(Ok(_))));
            }
            "taken".to_owned()
        }
        "cut off" => name_of_cuts(&receiver.cut_off(&key(), step.sending)),
        "release" => name_of_cuts(&receiver.release(&release(step.device_number, step.epoch))),
        "hand over" => name_of_cuts(&receiver.release(&Release {
            handed_over: true,
            ..release(step.device_number, step.epoch)
        })),
        "halt" => name_of_cuts(&receiver.halt(step.epoch)),
        "cancel" => {
            receiver.cancelled(&key(), step.sending);
            NOTHING.to_owned()
        }
        "forget" => {
            receiver.forget(&[key()]);
            NOTHING.to_owned()
        }
        "erase" => name_of_cuts(&receiver.erase("k-")),
        "erase another" => name_of_cuts(&receiver.erase("o-")),
        "reached" => {
            receiver.reached(&key(), step.sending, step.to);
            NOTHING.to_owned()
        }
        "remove" => {
            receiver.remove(&[step.device_number]);
            NOTHING.to_owned()
        }
        "ended" => {
            receiver.ended(&key(), step.sending);
            NOTHING.to_owned()
        }
        other => return Err(format!("no such step: {other}").into()),
    };
    Ok(said)
}

#[test]
fn every_output_goes_as_the_file_says() -> Result<(), Box<dyn Error>> {
    let arm = Arc::new(Package::parse(ARM)?);
    let flows: Vec<Flow> = serde_json::from_str(include_str!(
        "../../../pkg/sdk/receive/testdata/outputs.json"
    ))?;
    assert!(!flows.is_empty());
    for flow in flows {
        let mut receiver = Receiver::new(run());
        receiver.add(1, "desk.arm", Arc::clone(&arm), epoch());
        for (number, step) in flow.steps.iter().enumerate() {
            let said = does(&mut receiver, step, &arm)?;
            assert_eq!(said, step.want, "{}, step {number}", flow.name);
        }
    }
    Ok(())
}
