use serde_derive::{Deserialize, Serialize};
use serde_test::{assert_de_tokens_error, assert_tokens, Token};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Held {
    #[serde(with = "uuid::serde::bytes")]
    id: Uuid,
}

const BYTES: &[u8; 16] = b"F9168C5E-CEB2-4F";

#[test]
fn one_byte_string_both_ways() {
    let held = Held {
        id: Uuid::from_slice(BYTES).unwrap(),
    };
    let tokens = [
        Token::Struct { name: "Held", len: 1 },
        Token::Str("id"),
        Token::Bytes(BYTES),
        Token::StructEnd,
    ];
    assert_tokens(&held, &tokens);
}

#[test]
#[should_panic]
fn another_length_is_refused() {
    let tokens = [
        Token::Struct { name: "Held", len: 1 },
        Token::Str("id"),
        Token::Bytes(b"short"),
        Token::StructEnd,
    ];
    assert_de_tokens_error::<Held>(&tokens, "no such message");
}
