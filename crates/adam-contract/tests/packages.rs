//! Packages of kinds, read as the core reads them.

use adam_contract::DESCRIPTORS;
use adam_contract::body::v1alpha1::{Plugin, Spec};
use adam_contract::kind::{Lasting, Package, PackageError};
use adam_contract::unknown::unknown_fields;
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
        unknown_fields(&descriptor, &known).unwrap(),
        Vec::<String>::new()
    );

    // Field 99 as a varint, at the end of a plugin (field 2 of Spec).
    let mut inner = plugin.encode_to_vec();
    inner.extend([0x98, 0x06, 0x01]);
    let mut bytes = vec![0x12, u8::try_from(inner.len()).unwrap()];
    bytes.extend(inner);
    assert_eq!(
        unknown_fields(&descriptor, &bytes).unwrap(),
        vec!["plugins[0]#99"]
    );
}
