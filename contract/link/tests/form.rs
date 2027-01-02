//! The form of the contract that a later change has to keep.

use std::collections::BTreeSet;
use std::error::Error;

use adam_link::kind::{DeliveryClass, Lasting, PieceDelivery};
use adam_link::*;
use prost_reflect::DescriptorPool;

/// What every receiver of a part can take, and what the core takes before it said more.
const TO_A_PART: usize = 256;
const TO_THE_CORE: usize = 4096;

const LONG: u64 = u64::MAX;
const WIDE: u32 = u32::MAX;

fn pool() -> Result<DescriptorPool, Box<dyn Error>> {
    let files = [
        "adam/link/v1alpha1/link.proto",
        "adam/kind/v1beta1/kind.proto",
        "adam/kind/v1beta2/kind.proto",
    ];
    let mut compiler = protox::Compiler::new([concat!(env!("CARGO_MANIFEST_DIR"), "/../proto")])?;
    compiler.include_imports(true).open_files(files)?;
    Ok(compiler.descriptor_pool())
}

fn word(word: word::Word) -> Word {
    Word { word: Some(word) }
}

fn key() -> Option<Key> {
    Some(Key {
        origin: LONG,
        number: LONG,
    })
}

#[test]
fn the_base_words_keep_their_numbers_and_one_byte_of_tag() -> Result<(), Box<dyn Error>> {
    let message = pool()?
        .get_message_by_name("adam.link.v1alpha1.Word")
        .ok_or("no Word")?;
    let base: Vec<_> = (1..=15)
        .map(|number| message.get_field(number).map(|f| f.name().to_owned()))
        .collect();
    let named = [
        "hello",
        "bye",
        "register",
        "registered",
        "event",
        "act",
        "report",
        "settle",
        "ask",
        "stop",
        "stopped",
        "alive",
    ];
    assert_eq!(base[..12], named.map(|name| Some(name.to_owned())));
    assert_eq!(base[12..], [None, None, None]);
    assert!(message.reserved_ranges().any(|range| range == (13..16)));
    Ok(())
}

#[test]
fn a_value_that_is_not_known_is_the_careful_one() {
    let later = 99;
    let device = Device {
        state: later,
        ..Default::default()
    };
    assert_eq!(device.state(), DeviceState::Unspecified);
    let ended = Ended {
        outcome: later,
        why: later,
        ..Default::default()
    };
    assert_eq!(ended.outcome(), Outcome::Unspecified);
    assert_eq!(ended.why(), Why::Unspecified);
    let unit = Unit {
        reach: later,
        ..Default::default()
    };
    assert_eq!(unit.reach(), Reach::Unspecified);
    let limits = Limits {
        guard: later,
        ..Default::default()
    };
    assert_eq!(limits.guard(), Guard::Unspecified);
    let registered = Registered {
        why: later,
        ..Default::default()
    };
    assert_eq!(registered.why(), RegisterWhy::Unspecified);
    assert!(!registered.taken);
    let kept = Kept {
        why: later,
        ..Default::default()
    };
    assert_eq!(kept.why(), KeepWhy::Unspecified);
    assert!(!kept.kept);
    // Among what the other needs it stays there, as one that is not known.
    let hello = Hello {
        needs: vec![later],
        ..Default::default()
    };
    assert_eq!(hello.needs.len(), 1);
    assert!(Addition::try_from(later).is_err());
    let action = kind::ActionRule {
        lasting: later,
        ..Default::default()
    };
    assert_eq!(action.lasting(), Lasting::Unspecified);
    let piece = kind::PieceRule {
        delivery: later,
        ..Default::default()
    };
    assert_eq!(piece.delivery(), PieceDelivery::Unspecified);
    let stream = kind::StreamRule {
        delivery: later,
        ..Default::default()
    };
    assert_eq!(stream.delivery(), DeliveryClass::Unspecified);
}

#[test]
fn a_word_and_a_stop_of_a_form_that_is_not_known_are_read_as_such() -> Result<(), DecodeError> {
    // Field 40 of Word and field 15 of Stop, each an empty message.
    let later = Word::decode([0xC2, 0x02, 0x00].as_slice())?;
    assert_eq!(later.word, None);
    let stop = Stop::decode([0x7A, 0x00, 0x20, 0x07].as_slice())?;
    assert_eq!(stop.what, None);
    assert_eq!(stop.epoch, 7);
    Ok(())
}

#[test]
fn values_that_are_all_zero_are_told_apart_from_values_that_did_not_change()
-> Result<(), DecodeError> {
    for values in [Some(vec![]), None] {
        let device = Device {
            values,
            ..Default::default()
        };
        assert_eq!(Device::decode(device.encode_to_vec().as_slice())?, device);
    }
    Ok(())
}

#[test]
fn what_the_core_says_to_every_part_fits_the_smallest_word() {
    let hello = Hello {
        versions: vec![WIDE],
        session: 255,
        max_word: 1 << 20,
        lost_after_ms: 60_000,
        room: WIDE,
        can: (1..=12).collect(),
        needs: (1..=12).collect(),
        program: "p".repeat(48),
        now_us: LONG,
        unix_ns: i64::MAX,
        run: LONG,
        origin: LONG,
        ..Default::default()
    };
    let bye = Bye {
        why: 99,
        text: "t".repeat(120),
        again_after_ms: WIDE,
    };
    let registered = Registered {
        unit: WIDE,
        mark: LONG,
        epoch: WIDE,
        taken: true,
        why: 99,
        text: "t".repeat(120),
        readers: 255,
    };
    let act = Act {
        device: WIDE,
        r#type: WIDE,
        key: key(),
        retry: WIDE,
        arguments: vec![1; 128],
        seen_us: LONG,
        epoch: WIDE,
        start_before_us: LONG,
        under: key(),
    };
    let halt = Stop {
        what: Some(stop::What::Halt(StopAll {
            text: "t".repeat(120),
        })),
        epoch: WIDE,
    };
    let ask = Ask {
        key: key(),
        retry: WIDE,
        device: WIDE,
        from: LONG,
    };
    for said in [
        word::Word::Hello(hello),
        word::Word::Bye(bye),
        word::Word::Registered(registered),
        word::Word::Act(act),
        word::Word::Stop(halt),
        word::Word::Ask(ask),
    ] {
        let said = word(said);
        assert!(
            said.encoded_len() <= TO_A_PART,
            "{}: {said:?}",
            said.encoded_len()
        );
    }
}

#[test]
fn the_longest_hello_of_a_part_fits_what_the_core_takes_before_its_own() {
    let hello = Hello {
        versions: vec![WIDE; 4],
        uses: vec![
            Use {
                name: "u".repeat(32),
                kind: "k".repeat(64),
                holds: true,
                can_lack: true,
            };
            32
        ],
        max_word: 1 << 20,
        lost_after_ms: 60_000,
        room: WIDE,
        can: (1..=12).collect(),
        needs: (1..=12).collect(),
        program: "p".repeat(48),
        ..Default::default()
    };
    let hello = word(word::Word::Hello(hello));
    assert!(
        hello.encoded_len() <= TO_THE_CORE,
        "{}",
        hello.encoded_len()
    );
}

#[test]
fn the_options_of_both_versions_of_the_kind_rules_go_into_one_program() -> Result<(), Box<dyn Error>>
{
    let mut seen = BTreeSet::new();
    let pool = pool()?;
    for option in pool.all_extensions() {
        let message = option.containing_message().full_name().to_owned();
        assert!(
            seen.insert((message, option.number())),
            "{} has the number of another",
            option.full_name()
        );
    }
    assert_eq!(seen.len(), 8);
    Ok(())
}
