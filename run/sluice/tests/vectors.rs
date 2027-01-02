//! The seal of this crate against that of sluice's own library, which made `vectors.json`.
#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use adam_sluice::{Fields, VALUE_LABEL, check_value, seal};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hpke::aead::ChaCha20Poly1305;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable as _, Kem, OpModeR, Serializable as _, single_shot_open};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vectors {
    /// The private key that opens them, made for these vectors alone.
    test_key: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    label: String,
    fields: Fields,
    value: String,
    info: String,
    sealed: String,
}

fn vectors() -> Vectors {
    serde_json::from_str(include_str!("vectors.json")).expect("the vectors")
}

fn open(key: &<X25519HkdfSha256 as Kem>::PrivateKey, info: &[u8], sealed: &str) -> Vec<u8> {
    let bytes = STANDARD.decode(sealed).expect("base64");
    let (encapped, ciphertext) = bytes.split_at(32);
    let encapped = <X25519HkdfSha256 as Kem>::EncappedKey::from_bytes(encapped).expect("a key");
    single_shot_open::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
        &OpModeR::Base,
        key,
        &encapped,
        info,
        ciphertext,
        &[],
    )
    .expect("it opens")
}

#[test]
fn the_info_of_each_shape_is_that_of_the_go_library() {
    let vectors = vectors();
    assert_eq!(vectors.cases.len(), 15);
    for case in &vectors.cases {
        let info = case.fields.info(&case.label).expect("an info");
        let theirs = STANDARD.decode(&case.info).expect("base64");
        assert_eq!(
            String::from_utf8_lossy(&info),
            String::from_utf8_lossy(&theirs)
        );
    }
}

#[test]
fn what_the_go_library_sealed_opens() {
    let vectors = vectors();
    let key = STANDARD.decode(&vectors.test_key).expect("base64");
    let key = <X25519HkdfSha256 as Kem>::PrivateKey::from_bytes(&key).expect("a key");
    for case in &vectors.cases {
        let info = case.fields.info(&case.label).expect("an info");
        assert_eq!(open(&key, &info, &case.sealed), case.value.as_bytes());
    }
}

#[test]
fn what_is_sealed_here_opens_and_differs_each_time() {
    let (private, public) = X25519HkdfSha256::gen_keypair();
    let info = Fields::default().info(VALUE_LABEL).expect("an info");
    let first = seal(&public.to_bytes(), &info, b"a value").expect("sealed");
    let second = seal(&public.to_bytes(), &info, b"a value").expect("sealed");
    assert_ne!(first, second);
    assert_eq!(open(&private, &info, &first), b"a value");
}

#[test]
fn a_value_that_no_header_takes_is_refused_without_saying_it() {
    let long = vec![b'a'; (8 << 10) + 1];
    for value in [
        &b""[..],
        &long,
        b"se\ncret",
        b"se\rcret",
        b"se\0cret",
        b"se\x7fcret",
        b"se\xffcret",
    ] {
        let refused = check_value(value).expect_err("refused");
        assert!(!format!("{refused} {refused:?}").contains("cret"));
    }
    for value in [&b"a\tb"[..], "é \u{85}".as_bytes(), &long[1..]] {
        assert!(check_value(value).is_ok());
    }
}
