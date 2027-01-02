// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! The package of a kind, and messages held against it.

#[path = "body/package.rs"]
mod package;

use adam_core_decide::Kind;
use adam_link::Message as _;
use package::{limb, package};
use prost_types::FileDescriptorSet;

fn read(source: &str) -> Result<Kind, String> {
    Kind::parse(&package(source).unwrap()).map_err(|error| error.to_string())
}

/// A kind with one action, which carries `rule` and has `fields`.
fn with_action(rule: &str, fields: &str) -> Result<Kind, String> {
    with(
        r#"name: "never.seen/one/v1""#,
        &format!(
            "message Go {{ option (adam.kind.v1beta2.action) = {{{rule}}}; {fields} }}
             message Inner {{ int32 deep = 1 [(adam.kind.v1beta2.field) = {{required: true}}]; }}
             message Again {{ Again next = 1; }}
             enum Colour {{ COLOUR_UNSPECIFIED = 0; COLOUR_RED = 1; }}"
        ),
    )
}

fn with(kind: &str, messages: &str) -> Result<Kind, String> {
    read(&format!(
        r#"syntax = "proto3"; package one; import "adam/kind/v1beta2/kind.proto";
           option (adam.kind.v1beta2.kind) = {{{kind}}}; {messages}"#
    ))
}

/// What the check says of `bytes` as the arguments of an action with these fields.
fn said(fields: &str, bytes: &[u8]) -> Result<(), String> {
    let kind = with_action(r#"number: 1 name: "go""#, fields).unwrap();
    kind.check_arguments(&kind.actions[&1], bytes)
}

#[test]
fn a_package_holds_the_kind_alone_and_says_what_the_kind_says() {
    let package = limb();
    assert_eq!(
        FileDescriptorSet::decode(package.as_slice())
            .unwrap()
            .file
            .len(),
        1
    );
    let kind = Kind::parse(&package).unwrap();
    assert_eq!((kind.name.as_str(), kind.minor), ("never.seen/limb/v1", 2));
    assert_eq!(kind.version().digest.to_le_bytes(), kind.digest[..8]);
    assert_eq!(
        kind.actions.keys().copied().collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6]
    );
    assert!(kind.actions[&1].rule.ends_with_device);
    assert_eq!(kind.streams[&2].name, "bump");
    assert!(kind.check_values(&[8, 90]).is_ok());
    assert!(kind.check_values(&[8, 91]).is_err());
}

#[test]
fn a_package_that_says_too_little_or_too_much_is_refused() {
    let go = "message Go { option (adam.kind.v1beta2.action) = {number: 1 name: \"go\"}; }";
    let name = r#"name: "never.seen/one/v1""#;
    assert!(with(name, go).is_ok());
    let refused = [
        (r#"name: "one""#, go),
        (r#"name: "never.seen//v1""#, go),
        (r#"name: "never.seen/one/v1" values: "one.Gone""#, go),
        (
            name,
            r#"message Go { option (adam.kind.v1beta2.action) = {name: "go"}; }"#,
        ),
        (
            name,
            "message Go { option (adam.kind.v1beta2.action) = {number: 1}; }",
        ),
        (
            name,
            r#"message Go { option (adam.kind.v1beta2.action) = {number: 1 name: "go" end: "one.Gone"}; }"#,
        ),
        (
            name,
            r#"message Go { option (adam.kind.v1beta2.action) = {number: 1 name: "go" takes: {unit: "steps"}}; }"#,
        ),
        (
            name,
            r#"message Go { option (adam.kind.v1beta2.action) = {number: 1 name: "go" gives: {delivery: PIECE_DELIVERY_GAPS}}; }"#,
        ),
        (
            name,
            r#"message Go { option (adam.kind.v1beta2.action) = {number: 1 name: "go"}; }
               message Went { option (adam.kind.v1beta2.action) = {number: 1 name: "went"}; }"#,
        ),
        (
            name,
            r#"message Go { option (adam.kind.v1beta2.action) = {number: 1 name: "go"}; }
               message Went { option (adam.kind.v1beta2.action) = {number: 2 name: "go"}; }"#,
        ),
        (
            name,
            r#"message Seen { option (adam.kind.v1beta2.stream) = {number: 1 name: "seen"}; }"#,
        ),
        (
            name,
            r#"message Seen { option (adam.kind.v1beta2.stream) = {name: "seen" delivery: DELIVERY_CLASS_LOG}; }"#,
        ),
    ];
    for (kind, messages) in refused {
        assert!(with(kind, messages).is_err(), "{kind} {messages}");
    }
    assert!(
        read(r#"syntax = "proto3"; message Go {}"#).is_err(),
        "no kind at all"
    );
    assert!(Kind::parse(&[1, 2, 3]).is_err());
}

#[test]
fn a_rule_that_this_release_does_not_know_is_refused() {
    // The rule of an action, number 51011 of its options, has the field 16 more, which is no field of it, or a
    // value of `lasting` that is none.
    let package = limb();
    let rule = [8, 2, 18, 4, b'f', b'e', b'e', b'l'];
    let at = package
        .windows(rule.len())
        .position(|part| part == rule)
        .unwrap();
    assert!(Kind::parse(&package).is_ok());
    let changed = |from: &[u8], to: &[u8]| {
        let mut package = package.clone();
        let at = at
            + package[at..]
                .windows(from.len())
                .position(|part| part == from)
                .unwrap();
        package[at..at + to.len()].copy_from_slice(to);
        Kind::parse(&package)
            .map_err(|error| error.to_string())
            .unwrap_err()
    };
    // `safe_to_repeat` is 8 and `lasting` is 9.
    let field_16 = [0x80, 0x01, 0x81, 0x00];
    assert!(changed(&[8 << 3, 1, 9 << 3, 3], &field_16).contains("the field 16"));
    assert!(changed(&[9 << 3, 3], &[9 << 3, 7]).contains("the value 7"));
}

#[test]
fn a_limit_that_nobody_would_hold_is_refused() {
    let rule = |field: &str, rule: &str| {
        let field = format!("{field} = 1 [(adam.kind.v1beta2.field) = {{{rule}}}];");
        with_action(r#"number: 1 name: "go""#, &field)
    };
    let held = [
        ("int32 a", "has_range: true min: -1 max: 1"),
        ("repeated double a", "has_range: true max: 9007199254740992"),
        ("string a", "min_bytes: 2 max_bytes: 2"),
        ("repeated bytes a", "max_bytes: 2 max_items: 2"),
        ("map<string, Inner> a", "max_items: 2"),
        ("Inner a", "required: true"),
        ("Colour a", "required: true"),
    ];
    for (field, limits) in held {
        assert!(rule(field, limits).is_ok(), "{field} with {limits}");
    }
    let not_held = [
        ("string a", "has_range: true max: 1"),
        ("bool a", "has_range: true max: 1"),
        ("Colour a", "has_range: true max: 1"),
        ("Inner a", "has_range: true max: 1"),
        ("map<string, int32> a", "has_range: true max: 1"),
        ("int32 a", "has_range: true min: 2 max: 1"),
        ("int32 a", "max: 1"),
        ("double a", "has_range: true max: 9007199254740993"),
        ("int32 a", "max_bytes: 1"),
        ("map<string, string> a", "max_bytes: 1"),
        ("string a", "min_bytes: 2 max_bytes: 1"),
        ("string a", "max_items: 1"),
    ];
    for (field, limits) in not_held {
        assert!(rule(field, limits).is_err(), "{field} with {limits}");
    }
}

#[test]
fn arguments_keep_the_limits_of_their_fields() {
    let limits =
        |field: &str, rule: &str| format!("{field} = 1 [(adam.kind.v1beta2.field) = {{{rule}}}];");
    let whole = limits("int32 a", "has_range: true min: 1 max: 9");
    let signed = limits("sint32 a", "has_range: true min: -3 max: 3");
    let float = limits("float a", "has_range: true min: -1 max: 1");
    let text = limits("string a", "required: true min_bytes: 2 max_bytes: 3");
    let maybe = limits("optional string a", "required: true");
    let many = limits(
        "repeated int32 a",
        "has_range: true min: 1 max: 9 max_items: 2",
    );
    let map = limits("map<int32, Inner> a", "max_items: 1");
    let inner = limits("Inner a", "required: true");
    let oneof =
        "oneof which { int32 a = 1 [(adam.kind.v1beta2.field) = {required: true}]; int32 b = 2; }";
    let cases: [(&str, &[u8], bool); 35] = [
        (&whole, &[8, 9], true),
        (&whole, &[8, 10], false),
        // Not sent means 0, which is out of range, and so does a 0 that was sent.
        (&whole, &[], false),
        (&whole, &[8, 0], false),
        // The last of two counts for most readers, and the first for none that says so.
        (&whole, &[8, 9, 8, 9], false),
        (&whole, &[8, 9, 8, 0], false),
        (&whole, &[8, 0x89, 0x80, 0x80, 0x80, 0x10], false),
        (&signed, &[8, 5], true),
        (&signed, &[8, 7], false),
        (&float, &[13, 0, 0, 0x80, 0xBF], true),
        (&float, &[13, 1, 0, 0x80, 0x3F], false),
        (&float, &[13, 0, 0, 0xC0, 0x7F], false),
        (&text, &[10, 2, b'a', b'b'], true),
        (&text, &[10, 1, b'a'], false),
        (&text, &[10, 4, b'a', b'b', b'c', b'd'], false),
        (&text, &[10, 2, 0xFF, 0xFF], false),
        (&text, &[10, 0], false),
        (&text, &[], false),
        (&maybe, &[10, 1, b'a'], true),
        (&maybe, &[10, 0], false),
        (&many, &[8, 1, 8, 2], true),
        (&many, &[10, 2, 1, 2], true),
        (&many, &[8, 1, 10, 2, 1, 2], false),
        (&many, &[10, 1, 10], false),
        (&map, &[10, 6, 8, 1, 18, 2, 8, 1], true),
        // An entry without its value has one that is empty, and there `deep` is missing.
        (&map, &[10, 2, 8, 1], false),
        (&inner, &[10, 2, 8, 1], true),
        (&inner, &[10, 0], false),
        (&inner, &[], false),
        (oneof, &[16, 0], true),
        (oneof, &[], false),
        (oneof, &[8, 1, 16, 1], false),
        ("Colour a = 1;", &[8, 1], true),
        ("Colour a = 1;", &[8, 2], false),
        ("int32 a = 1;", &[16, 1], false),
    ];
    for (fields, bytes, good) in cases {
        assert_eq!(
            said(fields, bytes).is_ok(),
            good,
            "{fields} with {bytes:?}: {:?}",
            said(fields, bytes)
        );
    }
}

#[test]
fn bytes_that_are_no_message_are_refused() {
    let cases: [&[u8]; 7] = [
        &[8],
        &[8, 0x80],
        &[10, 5, 1],
        &[13, 0, 0, 0, 0],
        &[11],
        &[0, 0],
        &[8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 2],
    ];
    for bytes in cases {
        assert!(said("int64 a = 1;", bytes).is_err(), "{bytes:?}");
    }
}

#[test]
fn arguments_that_go_too_deep_or_hold_too_much_are_refused() {
    let nested = |count: usize| {
        (0..count).fold(Vec::new(), |inner: Vec<u8>, _| {
            let mut outer = vec![10, (inner.len() as u8) | 0x80, (inner.len() >> 7) as u8];
            outer.extend(inner);
            outer
        })
    };
    assert!(said("Again next = 1;", &nested(63)).is_ok());
    assert!(said("Again next = 1;", &nested(64)).is_err());
    let many = |count: usize| [8, 1].repeat(count);
    assert!(said("repeated int32 a = 1;", &many(65_536)).is_ok());
    assert!(said("repeated int32 a = 1;", &many(65_537)).is_err());
}

/// Like `read`, where a message that says `option deprecated = true` says instead that it is the entry of a map.
/// No compiler writes that into a package, so the bytes are changed.
fn with_entry(fields: &str, messages: &str) -> Result<Kind, String> {
    let source = format!(
        r#"syntax = "proto3"; package one; import "adam/kind/v1beta2/kind.proto";
           option (adam.kind.v1beta2.kind) = {{name: "never.seen/one/v1"}};
           message Go {{ option (adam.kind.v1beta2.action) = {{number: 1 name: "go"}}; {fields} }}
           message Pair {{ option deprecated = true; {messages} }}"#
    );
    let mut bytes = package(&source).unwrap();
    // The options are behind the fields, and the message is the last one.
    let at = bytes.windows(2).rposition(|two| two == [0x18, 1]);
    bytes[at.unwrap()] = 0x38;
    Kind::parse(&bytes).map_err(|error| error.to_string())
}

#[test]
fn the_entry_of_a_map_is_a_key_and_a_value_and_only_in_a_map() {
    let pair = "string key = 1; Go value = 2;";
    assert!(with_entry("repeated Pair pairs = 1;", pair).is_ok());
    for (fields, pair) in [
        ("Pair pair = 1;", pair),
        ("repeated Pair pairs = 1;", "string key = 1;"),
        ("repeated Pair pairs = 1;", "string key = 1; Go value = 3;"),
        (
            "repeated Pair pairs = 1;",
            "string key = 1; repeated Go value = 2;",
        ),
        ("repeated Pair pairs = 1;", "Go key = 1; Go value = 2;"),
        (
            "repeated Pair pairs = 1;",
            "string key = 1; Go value = 2; Go more = 3;",
        ),
        (
            "repeated Pair pairs = 1;",
            r#"option (adam.kind.v1beta2.action) = {number: 2 name: "pair"};
               string key = 1; Go value = 2;"#,
        ),
    ] {
        assert!(with_entry(fields, pair).is_err(), "{fields} {pair}");
    }
}

#[test]
fn what_an_entry_leaves_out_counts_like_what_it_says() {
    let rule = r#"[(adam.kind.v1beta2.field) = {max_items: 4096}]"#;
    let fields = format!("map<int32, Inner> a = 1 {rule}; map<int32, int32> b = 2 {rule};");
    // A value that is not said is checked as an empty one.
    assert!(said(&fields, &[10, 2, 8, 1]).is_err());
    assert!(said(&fields, &[18, 2, 8, 1]).is_ok());

    // In all at most 65,536 fields, with those that are looked at where they are not said.
    let fields = "map<int32, Again> a = 1;";
    assert!(said(fields, &[10, 0].repeat(21_845)).is_ok());
    assert!(said(fields, &[10, 0].repeat(21_846)).is_err());
    let rule = "[(adam.kind.v1beta2.field) = {has_range: true max: 1}]";
    let many: String = (1..=7)
        .map(|at| format!("int32 f{at} = {at} {rule}; "))
        .collect();
    let fields = format!("message Ruled {{ {many} }} repeated Ruled a = 1;");
    assert!(said(&fields, &[10, 0].repeat(8_192)).is_ok());
    assert!(said(&fields, &[10, 0].repeat(8_193)).is_err());
}

#[test]
fn a_description_that_is_too_long_or_holds_a_control_character_is_refused() {
    type Place = fn(&str) -> Result<Kind, String>;
    let places: [(usize, Place); 4] = [
        (1_024, |text| {
            with(
                &format!(r#"name: "never.seen/one/v1" description: "{text}""#),
                "",
            )
        }),
        (1_024, |text| {
            with_action(
                &format!(r#"number: 1 name: "go" description: "{text}""#),
                "",
            )
        }),
        (256, |text| {
            let rule = r#"number: 1 name: "seen" delivery: DELIVERY_CLASS_LOG"#;
            let stream = format!(
                r#"message Seen {{ option (adam.kind.v1beta2.stream) = {{{rule} description: "{text}"}}; }}"#
            );
            with(r#"name: "never.seen/one/v1""#, &stream)
        }),
        (256, |text| {
            let field =
                format!(r#"int32 a = 1 [(adam.kind.v1beta2.field) = {{description: "{text}"}}];"#);
            with_action(r#"number: 1 name: "go""#, &field)
        }),
    ];
    for (most, with) in places {
        assert!(with(&"a".repeat(most)).is_ok());
        assert!(with("왼손, \u{2014} 'so'").is_ok());
        let wrong = |text: &str| with(text).unwrap_err();
        assert!(wrong(&"a".repeat(most + 1)).contains("more than"), "{most}");
        // Bytes count, not characters.
        assert!(wrong(&"손".repeat(most / 3 + 1)).contains("more than"));
        let escaped = ["\\n", "\\t", "\\033", "\\177", "\\302\\205"].map(str::to_string);
        let separators = ['\u{2028}', '\u{2029}', '\u{61c}', '\u{200e}', '\u{200f}'];
        let directions = ('\u{202a}'..='\u{202e}').chain('\u{2066}'..='\u{2069}');
        let plain = separators.into_iter().chain(directions);
        for control in escaped.into_iter().chain(plain.map(String::from)) {
            let text = format!("a{control}b");
            assert!(wrong(&text).contains("control"), "{control}");
        }
    }
}

#[test]
fn a_description_of_a_field_is_no_limit_on_it() {
    let many = |rule: &str| {
        let inner = format!(
            "message Many {{ Inner one = 1; repeated int32 a = 2 [packed = false]; int32 b = 3 {rule}; }}"
        );
        let field = "repeated Many all = 1;";
        let messages = format!(
            r#"message Go {{ option (adam.kind.v1beta2.action) = {{number: 1 name: "go"}}; {field} }} message Inner {{}} {inner}"#
        );
        with(r#"name: "never.seen/one/v1""#, &messages).unwrap()
    };
    // As many empty messages as arguments may have.
    let arguments = [0x0A, 0x00].repeat(65_536);
    for rule in ["", r#"[(adam.kind.v1beta2.field) = {description: "b"}]"#] {
        let kind = many(rule);
        assert_eq!(
            kind.check_arguments(&kind.actions[&1], &arguments),
            Ok(()),
            "{rule}"
        );
    }
}
