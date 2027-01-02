//! What the packages of the common kinds say, which a later change has to keep.

use std::error::Error;

use adam_kinds::{ALL, Common, command, files, keyboard, model, pointer, speaker, text, tools};
use prost_reflect::{DescriptorPool, DynamicMessage, Value};
use sha2::{Digest, Sha256};

/// The rules of a kind, which no package holds.
fn rules() -> Result<DescriptorPool, Box<dyn Error>> {
    let mut compiler = protox::Compiler::new([concat!(env!("CARGO_MANIFEST_DIR"), "/../proto")])?;
    compiler
        .include_imports(true)
        .open_files(["adam/kind/v1beta2/kind.proto"])?;
    Ok(compiler.descriptor_pool())
}

fn load(kind: &Common) -> Result<DescriptorPool, Box<dyn Error>> {
    let mut pool = rules()?;
    pool.decode_file_descriptor_set(kind.package)?;
    Ok(pool)
}

/// The option `name` of the rules, where `options` carry it.
fn option(pool: &DescriptorPool, options: &DynamicMessage, name: &str) -> Option<DynamicMessage> {
    let extension = pool.get_extension_by_name(&format!("adam.kind.v1beta2.{name}"))?;
    options
        .has_extension(&extension)
        .then(|| options.get_extension(&extension).as_message().cloned())?
}

fn field(rule: &DynamicMessage, name: &str) -> Option<Value> {
    rule.get_field_by_name(name).map(|value| value.into_owned())
}

fn number(rule: &DynamicMessage) -> u32 {
    field(rule, "number").and_then(|v| v.as_u32()).unwrap_or(0)
}

fn text_of(rule: &DynamicMessage, name: &str) -> String {
    field(rule, name)
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// One line for each action: its number and name, and each rule of it that is not left out.
fn actions(kind: &Common) -> Result<Vec<String>, Box<dyn Error>> {
    let pool = load(kind)?;
    let mut lines = Vec::new();
    for message in pool.all_messages() {
        let Some(rule) = option(&pool, &message.options(), "action") else {
            continue;
        };
        let mut line = format!("{} {}", number(&rule), text_of(&rule, "name"));
        for pieces in ["takes", "gives"] {
            if rule.has_field_by_name(pieces) {
                let piece = field(&rule, pieces).and_then(|v| v.as_message().cloned());
                let piece = piece.ok_or("no piece rule")?;
                let delivery = field(&piece, "delivery").and_then(|v| v.as_enum_number());
                line += &format!(
                    " {pieces}={}/{}",
                    text_of(&piece, "unit"),
                    delivery.unwrap_or(0)
                );
            }
        }
        for flag in [
            "safe_to_repeat",
            "needs_no_hold",
            "needs_observation",
            "needs_no_guard",
            "ends_with_device",
            "keeps",
        ] {
            if field(&rule, flag).and_then(|v| v.as_bool()) == Some(true) {
                line += &format!(" {flag}");
            }
        }
        let lasting = field(&rule, "lasting").and_then(|v| v.as_enum_number());
        line += &format!(" lasting={}", lasting.unwrap_or(0));
        lines.push(line);
    }
    lines.sort();
    Ok(lines)
}

/// The number and name of each stream.
fn streams(kind: &Common) -> Result<Vec<(u32, String)>, Box<dyn Error>> {
    let pool = load(kind)?;
    let mut streams: Vec<_> = pool
        .all_messages()
        .filter_map(|message| option(&pool, &message.options(), "stream"))
        .map(|rule| (number(&rule), text_of(&rule, "name")))
        .collect();
    streams.sort();
    Ok(streams)
}

#[test]
fn a_package_is_small_says_its_kind_and_has_the_digest_that_a_part_says()
-> Result<(), Box<dyn Error>> {
    for kind in ALL {
        assert!(
            kind.package.len() <= 8192,
            "{}: {} bytes",
            kind.name,
            kind.package.len()
        );
        let pool = load(&kind)?;
        let said: Vec<_> = pool
            .files()
            .filter_map(|file| option(&pool, &file.options(), "kind"))
            .collect();
        assert_eq!(said.len(), 1, "{}", kind.name);
        assert_eq!(text_of(&said[0], "name"), kind.name);
        assert_eq!(
            field(&said[0], "minor").and_then(|v| v.as_u32()),
            Some(kind.minor)
        );
        let values = text_of(&said[0], "values");
        assert!(values.is_empty() || pool.get_message_by_name(&values).is_some());
        let sha = Sha256::digest(kind.package);
        assert_eq!(kind.digest.to_le_bytes(), sha[..8], "{}", kind.name);
    }
    Ok(())
}

#[test]
fn each_kind_action_stream_and_field_has_a_description() -> Result<(), Box<dyn Error>> {
    for kind in ALL {
        let pool = load(&kind)?;
        let mut silent = Vec::new();
        let mut look = |what: &str, options: &DynamicMessage, rules: &[&str]| {
            let rules = rules.iter().filter_map(|rule| option(&pool, options, rule));
            let said: Vec<_> = rules.map(|rule| text_of(&rule, "description")).collect();
            if said.iter().any(String::is_empty) || said.is_empty() {
                silent.push(what.to_owned());
            }
        };
        let own = |file: &str| !file.starts_with("google/") && !file.starts_with("adam/kind/");
        for file in pool.files().filter(|file| own(file.name())) {
            look(file.name(), &file.options(), &["kind"]);
        }
        for message in pool
            .all_messages()
            .filter(|m| own(m.parent_file().name()) && !m.is_map_entry())
        {
            let options = message.options();
            if ["action", "stream"]
                .iter()
                .any(|rule| option(&pool, &options, rule).is_some())
            {
                look(message.full_name(), &options, &["action", "stream"]);
            }
            for field in message.fields() {
                look(field.full_name(), &field.options(), &["field"]);
            }
        }
        assert!(silent.is_empty(), "{}: {silent:?}", kind.name);
    }
    Ok(())
}

#[test]
fn a_package_holds_no_definition_that_is_the_same_in_each() -> Result<(), Box<dyn Error>> {
    for kind in ALL {
        let mut alone = DescriptorPool::new();
        let refused = alone.decode_file_descriptor_set(kind.package);
        let named = refused.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(named.contains("adam/kind/v1beta2/kind.proto"), "{named}");
    }
    Ok(())
}

#[test]
fn the_actions_keep_their_numbers_and_rules() -> Result<(), Box<dyn Error>> {
    assert_eq!(
        actions(&command::KIND)?,
        [
            "1 start gives=bytes/3 needs_no_guard keeps lasting=2",
            "2 signal needs_no_guard lasting=2",
        ]
    );
    assert_eq!(
        actions(&files::KIND)?,
        [
            "1 read gives=bytes/1 safe_to_repeat needs_no_hold needs_no_guard lasting=3",
            "2 write takes=bytes/1 safe_to_repeat needs_no_guard lasting=2",
            "3 remove safe_to_repeat needs_no_guard lasting=2",
            "4 list safe_to_repeat needs_no_hold needs_no_guard lasting=3",
            "5 search safe_to_repeat needs_no_hold needs_no_guard lasting=3",
        ]
    );
    assert_eq!(
        actions(&keyboard::KIND)?,
        [
            "1 press needs_no_guard ends_with_device lasting=2",
            "2 release needs_no_guard ends_with_device lasting=2",
            "3 type needs_no_guard ends_with_device lasting=2",
        ]
    );
    assert_eq!(
        actions(&model::KIND)?,
        [
            "1 answer takes=bytes/1 gives=parts/1 safe_to_repeat needs_no_hold needs_no_guard ends_with_device lasting=3"
        ]
    );
    assert_eq!(
        actions(&pointer::KIND)?,
        [
            "1 move safe_to_repeat needs_observation needs_no_guard ends_with_device lasting=3",
            "2 press needs_no_guard ends_with_device lasting=2",
            "3 release needs_no_guard ends_with_device lasting=2",
            "4 click needs_observation needs_no_guard ends_with_device lasting=2",
            "5 scroll needs_observation needs_no_guard ends_with_device lasting=2",
        ]
    );
    assert_eq!(
        actions(&speaker::KIND)?,
        ["1 play takes=samples/1 needs_no_guard ends_with_device lasting=1"]
    );
    assert_eq!(actions(&text::KIND)?, ["1 say needs_no_guard lasting=1"]);
    assert_eq!(actions(&tools::KIND)?, ["1 call needs_no_guard lasting=1"]);
    Ok(())
}

#[test]
fn the_numbers_of_the_code_are_the_numbers_of_the_packages() -> Result<(), Box<dyn Error>> {
    use adam_kinds::{microphone, monitor};
    let named = |lines: Vec<String>| -> Vec<String> {
        lines
            .iter()
            .map(|line| line.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect()
    };
    let said = |numbers: &[(u32, &str)]| -> Vec<String> {
        numbers
            .iter()
            .map(|(n, name)| format!("{n} {name}"))
            .collect()
    };
    use command::action as c;
    assert_eq!(
        named(actions(&command::KIND)?),
        said(&[(c::START, "start"), (c::SIGNAL, "signal")])
    );
    use files::action as f;
    assert_eq!(
        named(actions(&files::KIND)?),
        said(&[
            (f::READ, "read"),
            (f::WRITE, "write"),
            (f::REMOVE, "remove"),
            (f::LIST, "list"),
            (f::SEARCH, "search"),
        ])
    );
    use keyboard::action as k;
    assert_eq!(
        named(actions(&keyboard::KIND)?),
        said(&[
            (k::PRESS, "press"),
            (k::RELEASE, "release"),
            (k::TYPE, "type")
        ])
    );
    assert_eq!(
        named(actions(&model::KIND)?),
        said(&[(model::action::ANSWER, "answer")])
    );
    use pointer::action as p;
    assert_eq!(
        named(actions(&pointer::KIND)?),
        said(&[
            (p::MOVE, "move"),
            (p::PRESS, "press"),
            (p::RELEASE, "release"),
            (p::CLICK, "click"),
            (p::SCROLL, "scroll"),
        ])
    );
    assert_eq!(
        named(actions(&speaker::KIND)?),
        said(&[(speaker::action::PLAY, "play")])
    );
    assert_eq!(
        named(actions(&text::KIND)?),
        said(&[(text::action::SAY, "say")])
    );
    assert_eq!(
        named(actions(&tools::KIND)?),
        said(&[(tools::action::CALL, "call")])
    );

    let stream = |number: u32, name: &str| vec![(number, name.to_owned())];
    assert_eq!(
        streams(&keyboard::KIND)?,
        stream(keyboard::stream::STATE, "state")
    );
    assert_eq!(
        streams(&pointer::KIND)?,
        stream(pointer::stream::STATE, "state")
    );
    assert_eq!(
        streams(&microphone::KIND)?,
        stream(microphone::stream::SOUND, "sound")
    );
    assert_eq!(
        streams(&monitor::KIND)?,
        stream(monitor::stream::PICTURE, "picture")
    );
    assert_eq!(
        streams(&tools::KIND)?,
        stream(tools::stream::TOOLS, "tools")
    );
    for kind in [
        command::KIND,
        files::KIND,
        model::KIND,
        speaker::KIND,
        text::KIND,
    ] {
        assert_eq!(streams(&kind)?, [], "{}", kind.name);
    }
    Ok(())
}
