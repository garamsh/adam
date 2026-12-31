//! Packages of kinds, read as the core reads them.

use std::error::Error;

use adam_contract::DESCRIPTORS;
use adam_contract::body::v1alpha1::{Connection, Grant, Grants, Plugin, Spec, plugin};
use adam_contract::kind::{Lasting, Package, PackageError};
use adam_contract::plugin::v1alpha1::Reach;
use adam_contract::unknown::unknown_parts;
use prost::Message;
use prost_reflect::DescriptorPool;

fn common(name: &str) -> Option<Package> {
    Package::common()
        .ok()?
        .into_iter()
        .find(|package| package.version.name == name)
}

fn compile(files: &[&str]) -> Result<Vec<u8>, protox::Error> {
    let root = env!("CARGO_MANIFEST_DIR");
    let mut compiler = protox::Compiler::new([
        format!("{root}/tests/protos"),
        format!("{root}/../../proto"),
    ])?;
    compiler.include_imports(true).open_files(files)?;
    Ok(compiler.encode_file_descriptor_set())
}

#[test]
fn a_command_needs_an_intent_and_its_end_can_be_looked_up() {
    let package = common("adam.garam.sh/command/v1alpha1").unwrap();
    let start = &package.actions["start"];
    assert!(start.needs_intent());
    assert!(start.rule.end_can_be_looked_up);
    assert!(package.streams.contains_key("output"));
    assert_eq!(package.version.digest.len(), 32);
}

#[test]
fn a_read_needs_no_intent_and_a_write_does_though_it_is_safe_to_repeat() {
    let package = common("adam.garam.sh/files/v1alpha1").unwrap();
    assert!(!package.actions["read"].needs_intent());
    let write = &package.actions["write"];
    assert!(write.rule.safe_to_repeat);
    assert_eq!(write.rule.lasting(), Lasting::UnlessContained);
    assert!(write.needs_intent());
}

#[test]
fn a_kind_from_outside_is_read_without_knowing_it() {
    let package = Package::parse(&compile(&["acme/arm/v1alpha1/arm.proto"]).unwrap()).unwrap();
    assert_eq!(package.version.name, "acme.example/arm/v1alpha1");
    assert_eq!(package.version.minor, 3);
    assert_eq!(package.actions["move"].rule.lasting(), Lasting::Always);
    assert_eq!(package.streams["position"].piece.name(), "Position");
    let piece = |action: &str| package.actions[action].piece.as_ref().map(|p| p.name());
    assert_eq!(piece("follow"), Some("Targets"));
    assert_eq!(piece("move"), None);
}

#[test]
fn a_set_without_a_kind_or_with_two_is_refused() {
    let none = Package::parse(&compile(&["adam/kind/v1alpha1/kind.proto"]).unwrap());
    assert!(matches!(none, Err(PackageError::KindFiles(0))));
    let two = Package::parse(
        &compile(&[
            "acme/arm/v1alpha1/arm.proto",
            "adam/text/v1alpha1/text.proto",
        ])
        .unwrap(),
    );
    assert!(matches!(two, Err(PackageError::KindFiles(2))));
}

/// The package of a kind whose action has the field `declaration`, which carries `rule`.
fn with_rule(
    declaration: &str,
    rule: &str,
) -> Result<Result<Package, PackageError>, Box<dyn Error>> {
    let field = format!("{declaration} = 1 [(adam.kind.v1alpha1.field) = {{{rule}}}];");
    with_action(r#"type: "go""#, &field)
}

/// The package of a kind with one action, which carries `rule` and has `fields`.
fn with_action(rule: &str, fields: &str) -> Result<Result<Package, PackageError>, Box<dyn Error>> {
    with_rules(
        "",
        rule,
        r#"name: "seen", delivery: DELIVERY_CLASS_LOG"#,
        fields,
    )
}

/// The package of a kind that says `kind` beside its name, with one action, which carries `rule` and
/// has `fields`, and one stream, which carries `stream`.
fn with_rules(
    kind_rule: &str,
    rule: &str,
    stream: &str,
    fields: &str,
) -> Result<Result<Package, PackageError>, Box<dyn Error>> {
    let kind = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../proto/adam/kind/v1alpha1/kind.proto"
    ))?;
    let limits = "  uint64 min_bytes = 7;";
    assert!(kind.contains(limits));
    // As a later release may have it.
    let kind = kind
        .replace(limits, &format!("{limits}\n  bool later = 8;"))
        .replace(
            "string position_unit = 11;",
            "string position_unit = 11;\n  Later later = 12;",
        )
        .replace(
            "DeliveryClass delivery = 2;",
            "DeliveryClass delivery = 2;\n  bool later = 4;",
        )
        .replace(
            "string values = 3;",
            "string values = 3;\n  bool later = 4;",
        )
        .replace(
            "LASTING_NEVER = 3;",
            "LASTING_NEVER = 3;\n  LASTING_LATER = 4;",
        )
        .replace(
            "DELIVERY_CLASS_LOG = 3;",
            "DELIVERY_CLASS_LOG = 3;\n  DELIVERY_CLASS_LATER = 4;",
        );
    let kind = format!("{kind}\nmessage Later {{ bool inside = 1; }}\n");
    let source = format!(
        r#"syntax = "proto3";
        package acme.one.v1alpha1;
        import "adam/kind/v1alpha1/kind.proto";
        option (adam.kind.v1alpha1.kind) = {{name: "acme.example/one/v1alpha1" {kind_rule}}};
        enum Colour {{ COLOUR_UNSPECIFIED = 0; }}
        message Inner {{}}
        message Go {{
          option (adam.kind.v1alpha1.action) = {{{rule}}};
          {fields}
        }}
        message Seen {{ option (adam.kind.v1alpha1.stream) = {{{stream}}}; }}"#
    );
    let files = [
        ("adam/kind/v1alpha1/kind.proto", kind),
        ("one.proto", source),
    ];
    let mut resolver = protox::file::ChainFileResolver::new();
    resolver.add(protox::file::GoogleFileResolver::new());
    resolver.add(Sources(files));
    let mut compiler = protox::Compiler::with_file_resolver(resolver);
    compiler.include_imports(true).open_file("one.proto")?;
    Ok(Package::parse(&compiler.encode_file_descriptor_set()))
}

struct Sources([(&'static str, String); 2]);

impl protox::file::FileResolver for Sources {
    fn open_file(&self, name: &str) -> Result<protox::file::File, protox::Error> {
        match self.0.iter().find(|(own, _)| *own == name) {
            Some((_, source)) => protox::file::File::from_source(name, source),
            None => Err(protox::Error::file_not_found(name)),
        }
    }
}

#[test]
fn a_limit_that_no_receiver_would_hold_is_refused() {
    let held = [
        ("int32 a", "has_range: true, min: -1, max: 1"),
        (
            "repeated double a",
            "has_range: true, max: 9007199254740992",
        ),
        ("string a", "min_bytes: 2, max_bytes: 2"),
        ("repeated bytes a", "max_bytes: 2, max_items: 2"),
        ("map<string, Inner> a", "max_items: 2"),
        ("Inner a", "required: true"),
        ("Colour a", "required: true"),
    ];
    for (field, rule) in held {
        assert!(
            with_rule(field, rule).unwrap().is_ok(),
            "{field} with {rule}"
        );
    }
    let not_held = [
        ("string a", "has_range: true, max: 1"),
        ("bool a", "has_range: true, max: 1"),
        ("Colour a", "has_range: true, max: 1"),
        ("Inner a", "has_range: true, max: 1"),
        ("map<string, int32> a", "has_range: true, max: 1"),
        ("int32 a", "has_range: true, min: 2, max: 1"),
        ("int32 a", "max: 1"),
        ("int32 a", "min: 1"),
        ("double a", "has_range: true, max: 9007199254740993"),
        ("float a", "has_range: true, min: -9007199254740993"),
        ("int32 a", "max_bytes: 1"),
        ("int32 a", "min_bytes: 1"),
        ("map<string, string> a", "max_bytes: 1"),
        ("string a", "min_bytes: 2, max_bytes: 1"),
        ("string a", "max_items: 1"),
        ("int32 a", "later: true"),
    ];
    for (field, rule) in not_held {
        let refused = with_rule(field, rule).unwrap();
        assert!(
            matches!(&refused, Err(PackageError::Rule { message, .. }) if message == "acme.one.v1alpha1.Go.a"),
            "{field} with {rule}: {refused:?}"
        );
    }
}

#[test]
fn a_rule_with_a_part_that_this_release_does_not_know_is_refused_by_name_and_number() {
    let action = r#"type: "go""#;
    let stream = r#"name: "seen", delivery: DELIVERY_CLASS_LOG"#;
    assert!(with_rules("minor: 1", action, stream, "").unwrap().is_ok());

    let one = "acme.one.v1alpha1";
    let refused = [
        (
            with_rules("later: true", action, stream, ""),
            "one.proto".to_owned(),
            "`KindRule`",
            "#4",
        ),
        (
            with_action(r#"type: "go", later: {inside: true}"#, ""),
            format!("{one}.Go"),
            "`ActionRule`",
            "#12",
        ),
        (
            with_action(r#"type: "go", lasting: LASTING_LATER"#, ""),
            format!("{one}.Go"),
            "`ActionRule`",
            "lasting=4",
        ),
        (
            with_rules("", action, &format!("{stream}, later: true"), ""),
            format!("{one}.Seen"),
            "`StreamRule`",
            "#4",
        ),
        (
            with_rules(
                "",
                action,
                r#"name: "seen", delivery: DELIVERY_CLASS_LATER"#,
                "",
            ),
            format!("{one}.Seen"),
            "`StreamRule`",
            "delivery=4",
        ),
        (
            with_rule("int32 a", "later: true"),
            format!("{one}.Go.a"),
            "`FieldRule`",
            "#8",
        ),
    ];
    for (read, carrier, rule, part) in refused {
        let refused = read.unwrap();
        assert!(
            matches!(&refused, Err(PackageError::Rule { message, problem })
                if *message == carrier && problem.contains(rule) && problem.ends_with(&format!(": {part}"))),
            "{rule} {part}: {refused:?}"
        );
    }
}

#[test]
fn an_action_that_takes_pieces_says_what_they_hold_and_what_is_counted() {
    let piece = r#"piece: "acme.one.v1alpha1.Inner""#;
    let unit = r#"position_unit: "samples""#;
    let read = |more: &str| with_action(&format!(r#"type: "go" {more}"#), "").unwrap();
    assert!(read(&format!("{piece} {unit}")).is_ok());
    let elsewhere = format!(r#"piece: "acme.one.v1alpha1.Outer" {unit}"#);
    for more in [piece, unit, elsewhere.as_str()] {
        let refused = read(more);
        assert!(
            matches!(&refused, Err(PackageError::Rule { message, .. }) if message == "acme.one.v1alpha1.Go"),
            "{more}: {refused:?}"
        );
    }
}

#[test]
fn an_unknown_field_deep_in_a_spec_is_found() {
    let pool = DescriptorPool::decode(DESCRIPTORS).unwrap();
    let descriptor = pool.get_message_by_name("adam.body.v1alpha1.Spec").unwrap();
    let plugin = Plugin {
        name: "brain".to_owned(),
        ..Plugin::default()
    };
    let known = Spec {
        name: "one".to_owned(),
        plugins: vec![plugin.clone()],
        ..Spec::default()
    }
    .encode_to_vec();
    assert_eq!(
        unknown_parts(&descriptor, &known).unwrap(),
        Vec::<String>::new()
    );

    // Field 99 as a varint, at the end of a plugin (field 2 of Spec).
    let mut inner = plugin.encode_to_vec();
    inner.extend([0x98, 0x06, 0x01]);
    let mut bytes = vec![0x12, u8::try_from(inner.len()).unwrap()];
    bytes.extend(inner);
    assert_eq!(
        unknown_parts(&descriptor, &bytes).unwrap(),
        vec!["plugins[0]#99"]
    );
}

#[test]
fn an_unknown_value_of_an_enum_is_found() {
    let pool = DescriptorPool::decode(DESCRIPTORS).unwrap();
    let find = |message: &str, bytes: Vec<u8>| {
        let descriptor = pool.get_message_by_name(message).unwrap();
        unknown_parts(&descriptor, &bytes).unwrap()
    };
    let spec = |reach: i32| {
        let role = plugin::Role::Connection(Connection {
            reach,
            ..Connection::default()
        });
        Spec {
            plugins: vec![Plugin {
                role: Some(role),
                ..Plugin::default()
            }],
            ..Spec::default()
        }
        .encode_to_vec()
    };
    let name = "adam.body.v1alpha1.Spec";
    assert!(find(name, spec(Reach::ThisMachine.into())).is_empty());
    assert_eq!(find(name, spec(9)), vec!["plugins[0].connection.reach=9"]);

    let grants = Grants {
        grants: vec![Grant {
            rights: vec![1, 77],
            ..Grant::default()
        }],
    };
    assert_eq!(
        find("adam.body.v1alpha1.Grants", grants.encode_to_vec()),
        vec!["grants[0].rights[1]=77"]
    );
}

#[test]
fn the_package_of_the_test_kind_is_that_of_its_definition() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../pkg/sdk/receive/testdata/arm.binpb"
    );
    let made = compile(&["acme/arm/v1alpha1/arm.proto"]).unwrap();
    if std::env::var_os("WRITE_ARM").is_some() {
        std::fs::write(path, &made).unwrap();
    }
    assert!(
        std::fs::read(path).is_ok_and(|kept| kept == made),
        "write it again with WRITE_ARM=1 cargo test -p adam-contract"
    );
}
