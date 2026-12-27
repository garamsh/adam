//! The cases that the Go SDK passes too.

use std::error::Error;
use std::sync::Arc;

use adam_contract::core::v1alpha1::{ActionContent, EndReason, Outcome};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{Act, Envelope, action_report::Report};
use adam_sdk::receive::Receiver;
use prost::Message;
use prost_reflect::DynamicMessage;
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
    receiver.release(&[1], case.released_early);
    receiver.add(1, "desk.device", Arc::clone(package), 5);
    receiver.halt(case.halted);
    receiver.release(&[1], case.released);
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
