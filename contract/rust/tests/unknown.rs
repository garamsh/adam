//! What a spec says that its definition does not know is found.

use adam_contract::DESCRIPTORS;
use adam_contract::body::v1beta1::{Connection, Plugin, Reach, Spec, plugin};
use adam_contract::unknown::unknown_parts;
use prost::Message;
use prost_reflect::DescriptorPool;

#[test]
fn an_unknown_field_deep_in_a_spec_is_found() {
    let pool = DescriptorPool::decode(DESCRIPTORS).unwrap();
    let descriptor = pool.get_message_by_name("adam.body.v1beta1.Spec").unwrap();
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
    let name = "adam.body.v1beta1.Spec";
    assert!(find(name, spec(Reach::ThisMachine.into())).is_empty());
    assert_eq!(find(name, spec(9)), vec!["plugins[0].connection.reach=9"]);
}
