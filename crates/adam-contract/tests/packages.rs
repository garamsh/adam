//! Packages of kinds, read as the core reads them.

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
    assert_eq!(package.version.minor, 2);
    assert_eq!(package.actions["move"].rule.lasting(), Lasting::Always);
    assert_eq!(package.streams["position"].piece.name(), "Position");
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
