// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! What the rules say of an action, and which rules they do not take.

use adam_contract::command::v1alpha1::Start;
use adam_contract::core::v1alpha1::ActionContent;
use adam_contract::files::v1alpha1::{Read, Write};
use adam_contract::plugin::v1alpha1::{Check, CheckerSettings, Judgement};
use adam_contract::speaker::v1alpha1::{Format, Play};
use adam_contract::text::v1alpha1::{Purpose, Say};
use adam_rules::rules::Rules;
use adam_sdk::judge::Kinds;
use prost::Message;
use prost_types::{ListValue, Struct, Value, value::Kind};

const COMMAND: &str = "adam.garam.sh/command/v1alpha1";
const FILES: &str = "adam.garam.sh/files/v1alpha1";
const TEXT: &str = "adam.garam.sh/text/v1alpha1";
const SPEAKER: &str = "adam.garam.sh/speaker/v1alpha1";

fn kinds() -> Kinds {
    Kinds::new(&CheckerSettings::default()).unwrap()
}

fn setting(value: &serde_json::Value) -> Value {
    let kind = match value {
        serde_json::Value::Null => Kind::NullValue(0),
        serde_json::Value::Bool(value) => Kind::BoolValue(*value),
        serde_json::Value::Number(number) => Kind::NumberValue(number.as_f64().unwrap()),
        serde_json::Value::String(text) => Kind::StringValue(text.clone()),
        serde_json::Value::Array(values) => Kind::ListValue(ListValue {
            values: values.iter().map(setting).collect(),
        }),
        serde_json::Value::Object(_) => Kind::StructValue(settings(value)),
    };
    Value { kind: Some(kind) }
}

fn settings(value: &serde_json::Value) -> Struct {
    let fields = value.as_object().unwrap().iter();
    Struct {
        fields: fields
            .map(|(name, value)| (name.clone(), setting(value)))
            .collect(),
    }
}

/// An action, as the core gives it to a checker.
struct Asked {
    device: &'static str,
    kind: &'static str,
    action: &'static str,
    arguments: Vec<u8>,
    tainted: bool,
}

impl Asked {
    fn new(
        device: &'static str,
        kind: &'static str,
        action: &'static str,
        arguments: &impl Message,
    ) -> Self {
        Self {
            device,
            kind,
            action,
            arguments: arguments.encode_to_vec(),
            tainted: false,
        }
    }

    fn by(&self, rules: &serde_json::Value) -> (Judgement, String) {
        let kinds = kinds();
        let rules = Rules::read(settings(rules), &kinds).unwrap();
        let content = ActionContent {
            device: self.device.to_owned(),
            r#type: self.action.to_owned(),
            arguments: self.arguments.clone().into(),
            observation: 0,
        };
        let check = Check {
            content: content.encode_to_vec().into(),
            kind: Some(kinds.get(self.kind).unwrap().version.clone()),
            tainted: self.tainted,
            ..Check::default()
        };
        rules.judge(&kinds.read(&check).unwrap())
    }

    fn said(&self, rules: &serde_json::Value) -> Judgement {
        self.by(rules).0
    }
}

fn run(script: &str) -> Asked {
    let start = Start {
        script: script.to_owned(),
        ..Start::default()
    };
    Asked::new("pc.command", COMMAND, "start", &start)
}

fn read(path: &str) -> Asked {
    let read = Read {
        path: path.to_owned(),
        ..Read::default()
    };
    Asked::new("pc.files", FILES, "read", &read)
}

/// Denies all but what the one rule allows, or allows all but what it does not.
fn one(default: &str, rule: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"default": default, "rules": [rule]})
}

#[test]
fn without_a_rule_the_default_says_it() {
    for (default, said) in [
        ("allow", Judgement::Allow),
        ("deny", Judgement::Deny),
        ("ask", Judgement::Ask),
    ] {
        assert_eq!(
            read("a").said(&serde_json::json!({"default": default})),
            said
        );
    }
}

#[test]
fn the_strictest_of_the_rules_counts_in_any_order() {
    let rule = |verdict: &str| serde_json::json!({"verdict": verdict, "reason": verdict});
    for (verdicts, said) in [
        (vec!["allow", "ask"], Judgement::Ask),
        (vec!["ask", "allow"], Judgement::Ask),
        (vec!["allow", "ask", "deny"], Judgement::Deny),
        (vec!["deny", "allow"], Judgement::Deny),
    ] {
        let rules: Vec<_> = verdicts.iter().map(|verdict| rule(verdict)).collect();
        let rules = serde_json::json!({"default": "deny", "rules": rules});
        let (judgement, reason) = read("a").by(&rules);
        assert_eq!(judgement, said, "{verdicts:?}");
        let words = if said == Judgement::Ask {
            "ask"
        } else {
            "deny"
        };
        assert_eq!(reason, words);
    }
}

#[test]
fn a_rule_is_about_one_device_or_all_of_a_connection() {
    let allows = |device: &str| {
        one(
            "deny",
            serde_json::json!({"verdict": "allow", "device": device}),
        )
    };
    assert_eq!(read("a").said(&allows("pc.files")), Judgement::Allow);
    assert_eq!(run("ls").said(&allows("pc.files")), Judgement::Deny);
    assert_eq!(run("ls").said(&allows("pc.*")), Judgement::Allow);
    assert_eq!(read("a").said(&allows("p.*")), Judgement::Deny);
}

#[test]
fn a_rule_is_about_a_kind_or_one_of_its_actions() {
    let kind = one(
        "deny",
        serde_json::json!({"verdict": "allow", "kind": FILES}),
    );
    assert_eq!(read("a").said(&kind), Judgement::Allow);
    assert_eq!(run("ls").said(&kind), Judgement::Deny);

    let action = serde_json::json!({"verdict": "deny", "kind": FILES, "action": "write"});
    let write = Write {
        path: "a".to_owned(),
        to: vec![0; 32].into(),
        from: Some(adam_contract::files::v1alpha1::write::From::Absent(true)),
        ..Write::default()
    };
    let write = Asked::new("pc.files", FILES, "write", &write);
    assert_eq!(write.said(&one("allow", action.clone())), Judgement::Deny);
    assert_eq!(read("a").said(&one("allow", action)), Judgement::Allow);
}

#[test]
fn a_pattern_fits_the_whole_value() {
    let allows = one(
        "deny",
        serde_json::json!({"verdict": "allow", "kind": COMMAND, "action": "start",
            "arguments": {"script": "git (status|diff)"}}),
    );
    assert_eq!(run("git status").said(&allows), Judgement::Allow);
    for script in [
        "git status; rm -r .",
        "sudo git status",
        "git status\nrm -r .",
    ] {
        assert_eq!(run(script).said(&allows), Judgement::Deny, "{script}");
    }
    let denies = one(
        "allow",
        serde_json::json!({"verdict": "deny", "kind": COMMAND, "action": "start",
            "arguments": {"script": ".*rm .*"}}),
    );
    assert_eq!(run("ls").said(&denies), Judgement::Allow);
    assert_eq!(run("true\nrm -r .\ntrue").said(&denies), Judgement::Deny);
}

#[test]
fn a_rule_that_allows_has_to_look_at_all_that_was_sent() {
    let with = |environment: &[(&str, &str)], folder: &str| {
        let start = Start {
            script: "git status".to_owned(),
            folder: folder.to_owned(),
            environment: environment
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        };
        Asked::new("pc.command", COMMAND, "start", &start)
    };
    let allows = |arguments: serde_json::Value| {
        one(
            "deny",
            serde_json::json!({"verdict": "allow", "kind": COMMAND, "action": "start",
                "arguments": arguments}),
        )
    };
    let script = allows(serde_json::json!({"script": "git status"}));
    assert_eq!(with(&[], "").said(&script), Judgement::Allow);
    let (said, reason) = with(&[("BASH_ENV", "x")], "").by(&script);
    assert_eq!(said, Judgement::Deny);
    assert!(reason.contains("`environment`"), "{reason}");

    let more = allows(serde_json::json!({"script": "git status", "environment": "LANG=.*"}));
    assert_eq!(with(&[], "").said(&more), Judgement::Allow);
    assert_eq!(with(&[("LANG", "C")], "").said(&more), Judgement::Allow);
    let both = [("LANG", "C"), ("BASH_ENV", "x")];
    assert_eq!(with(&both, "").said(&more), Judgement::Deny);
    assert_eq!(with(&[], "/etc").said(&more), Judgement::Deny);
}

#[test]
fn one_value_is_enough_for_a_rule_that_denies() {
    let start = Start {
        script: "true".to_owned(),
        environment: [("A", "1"), ("LD_PRELOAD", "x")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into(),
        ..Start::default()
    };
    let asked = Asked::new("pc.command", COMMAND, "start", &start);
    let denies = one(
        "allow",
        serde_json::json!({"verdict": "deny", "kind": COMMAND, "action": "start",
            "arguments": {"environment": "LD_.*"}}),
    );
    assert_eq!(asked.said(&denies), Judgement::Deny);
    assert_eq!(run("true").said(&denies), Judgement::Allow);
}

#[test]
fn bytes_that_are_no_text_do_not_pass_a_pattern() {
    let denies = one(
        "allow",
        serde_json::json!({"verdict": "deny", "kind": FILES, "action": "write",
            "arguments": {"content": ".*password.*"}}),
    );
    let write = |content: &[u8]| {
        let write = Write {
            path: "a".to_owned(),
            to: vec![0; 32].into(),
            from: Some(adam_contract::files::v1alpha1::write::From::Absent(true)),
            content: content.to_vec().into(),
        };
        Asked::new("pc.files", FILES, "write", &write)
    };
    assert_eq!(write(b"nothing").said(&denies), Judgement::Allow);
    assert_eq!(write(b"\xff password \xfe").said(&denies), Judgement::Deny);
}

#[test]
fn numbers_and_names_of_an_enum_are_texts() {
    let report = Say {
        text: "done".to_owned(),
        purpose: Purpose::Report.into(),
        answers: vec![3, 12],
        ..Say::default()
    };
    let report = Asked::new("host.text", TEXT, "say", &report);
    let allows = |answers: &str| {
        one(
            "deny",
            serde_json::json!({"verdict": "allow", "kind": TEXT, "action": "say", "arguments":
                {"text": ".*", "purpose": "PURPOSE_REPORT", "answers": answers}}),
        )
    };
    assert_eq!(report.said(&allows("3|12")), Judgement::Allow);
    assert_eq!(report.said(&allows("3")), Judgement::Deny);
}

#[test]
fn a_field_that_was_not_sent_has_the_value_that_the_device_takes() {
    let allows = one(
        "deny",
        serde_json::json!({"verdict": "allow", "kind": FILES, "action": "read",
            "arguments": {"path": "a", "offset": "0"}}),
    );
    assert_eq!(read("a").said(&allows), Judgement::Allow);
    let later = Read {
        path: "a".to_owned(),
        offset: 7,
        ..Read::default()
    };
    let later = Asked::new("pc.files", FILES, "read", &later);
    assert_eq!(later.said(&allows), Judgement::Deny);
}

#[test]
fn a_field_in_a_message_has_the_names_on_the_way_to_it() {
    let play = Play {
        format: Some(Format {
            rate: 24_000,
            channels: 2,
        }),
    };
    let play = Asked::new("call.speaker", SPEAKER, "play", &play);
    let allows = |arguments: serde_json::Value| {
        one(
            "deny",
            serde_json::json!({"verdict": "allow", "kind": SPEAKER, "action": "play",
                "arguments": arguments}),
        )
    };
    let both = serde_json::json!({"format.rate": "24000", "format.channels": "[12]"});
    assert_eq!(play.said(&allows(both)), Judgement::Allow);
    let (said, reason) = play.by(&allows(serde_json::json!({"format.rate": "24000"})));
    assert_eq!(said, Judgement::Deny);
    assert!(reason.contains("`format.channels`"), "{reason}");
}

#[test]
fn a_rule_can_look_at_the_taint_mark() {
    let denies = one(
        "allow",
        serde_json::json!({"verdict": "deny", "tainted": true}),
    );
    let clean = read("a");
    let tainted = Asked {
        tainted: true,
        ..read("a")
    };
    assert_eq!(clean.said(&denies), Judgement::Allow);
    assert_eq!(tainted.said(&denies), Judgement::Deny);
}

#[test]
fn rules_that_cannot_be_used_are_not_taken() {
    let start = |more: serde_json::Value| {
        let mut rule = serde_json::json!({"verdict": "allow", "kind": COMMAND, "action": "start"});
        let fields = rule.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        one("deny", rule)
    };
    let bad = [
        (serde_json::json!({}), "default"),
        (serde_json::json!({"default": "maybe"}), "maybe"),
        (serde_json::json!({"default": "deny", "rule": []}), "`rule`"),
        (
            one("deny", serde_json::json!({"device": "pc.files"})),
            "verdict",
        ),
        (
            one(
                "deny",
                serde_json::json!({"verdict": "deny", "devise": "pc.files"}),
            ),
            "devise",
        ),
        (
            one(
                "deny",
                serde_json::json!({"verdict": "deny", "device": "pc"}),
            ),
            "`pc` is no device",
        ),
        (
            one(
                "deny",
                serde_json::json!({"verdict": "deny", "device": "*.files"}),
            ),
            "no device",
        ),
        (
            one(
                "deny",
                serde_json::json!({"verdict": "deny", "device": "pc.f*"}),
            ),
            "no device",
        ),
        (
            one(
                "deny",
                serde_json::json!({"verdict": "deny", "kind": "files"}),
            ),
            "no kind `files`",
        ),
        (
            one(
                "deny",
                serde_json::json!({"verdict": "deny", "action": "start"}),
            ),
            "name the `kind`",
        ),
        (
            one(
                "deny",
                serde_json::json!({"verdict": "deny", "arguments": {"script": "a"}}),
            ),
            "name the `action`",
        ),
        (
            start(serde_json::json!({"action": "stop"})),
            "no action `stop`",
        ),
        (
            start(serde_json::json!({"arguments": {"scrpt": "a"}})),
            "no field `scrpt`",
        ),
        (
            start(serde_json::json!({"arguments": {"script.a": "a"}})),
            "holds no others",
        ),
        (
            start(serde_json::json!({"arguments": {"script": "a)|(b"}})),
            "pattern of `script`",
        ),
        (
            start(serde_json::json!({"arguments": {"script": "("}})),
            "pattern of `script`",
        ),
    ];
    for (rules, names) in bad {
        let error = Rules::read(settings(&rules), &kinds())
            .map(|_| ())
            .unwrap_err();
        let said = error.to_string();
        assert!(said.contains(names), "{rules}: {said}");
    }
    assert!(Rules::read(settings(&start(serde_json::json!({}))), &kinds()).is_ok());
}
