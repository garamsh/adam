//! A brain over the Link contract, against a core played by hand.

mod link_core;

use std::time::Duration;

use adam_contract::command::v1beta1::Start;
use adam_contract::text::v1beta1::Heard;
use adam_link::word::Word as W;
use adam_link::{self as wire};
use adam_sdk::brain::{Brain, Inputted, News, Request, Told, Write};
use adam_sdk::connection::Program;
use adam_sdk::device::{Kind, Use};
use adam_sdk::end::{Outcome, Why};
use adam_sdk::kinds::command;
use link_core::{Core, Failed, link};
use prost::Message;
use tokio::time::timeout;

const ORIGIN: u64 = 0xa;

/// Opens a brain that uses one command device, and answers its `Hello`. Returns the name of the
/// kind that it said.
async fn open(max_word: u32) -> Result<(Brain, Core, String), Failed> {
    let (link, mut core) = link()?;
    let program = Program {
        name: "brain".to_owned(),
        version: "0".to_owned(),
    };
    let shell = Kind::common(command::KIND)?;
    assert!(shell.description().starts_with("Programs on a computer"));
    let [start, signal] = shell.actions().try_into().map_err(|_| "not two actions")?;
    assert_eq!(
        (start.name.as_str(), signal.name.as_str()),
        ("start", "signal")
    );
    assert!(start.description.starts_with("Runs a script"));
    let uses = vec![Use::new("shell", shell)];
    let opening = tokio::spawn(Brain::open(link, program, uses));
    let W::Hello(hello) = core.sure.hear().await? else {
        return Err("no hello".into());
    };
    assert!(hello.can.contains(&wire::Addition::Memory.into()));
    let [used] = hello.uses.as_slice() else {
        return Err("not one use".into());
    };
    let kind = used.kind.clone();
    core.sure
        .say(W::Hello(wire::Hello {
            versions: vec![1],
            max_word,
            lost_after_ms: 60_000,
            now_us: 1000,
            origin: ORIGIN,
            room: 1 << 20,
            can: vec![wire::Addition::Flow.into()],
            ..wire::Hello::default()
        }))
        .await?;
    Ok((opening.await??, core, kind))
}

fn devices(kind: &str) -> W {
    W::Register(wire::Register {
        unit: Some(wire::Unit {
            number: 1,
            name: "desk".to_owned(),
            ..wire::Unit::default()
        }),
        devices: vec![wire::Device {
            number: 7,
            name: "shell".to_owned(),
            kind: Some(wire::Kind {
                name: kind.to_owned(),
                ..wire::Kind::default()
            }),
            state: wire::DeviceState::Ready.into(),
            epoch: 3,
            description: "the shell of the desk".to_owned(),
            ..wire::Device::default()
        }],
        more: false,
    })
}

async fn next(brain: &mut Brain) -> Result<Told, Failed> {
    Ok(timeout(Duration::from_secs(10), brain.next()).await??)
}

#[tokio::test]
async fn hears_what_was_kept_acts_and_writes() -> Result<(), Failed> {
    let (mut brain, mut core, kind) = open(1 << 20).await?;
    assert!(brain.key().is_err(), "a name before Ready");
    core.sure
        .say(W::Recall(wire::Recall {
            number: 4,
            data: b"before".to_vec(),
            ..wire::Recall::default()
        }))
        .await?;
    core.sure.say(devices(&kind)).await?;
    let heard = Heard {
        text: "list the files".to_owned(),
        ..Heard::default()
    };
    core.sure
        .say(W::Input(wire::Input {
            number: 2,
            source: "person".to_owned(),
            trusted: true,
            what: Some(wire::input::What::Said(heard.encode_to_vec())),
            ..wire::Input::default()
        }))
        .await?;
    core.sure
        .say(W::Ready(wire::Ready {
            next_record: 5,
            next_action: 9,
        }))
        .await?;

    let told = next(&mut brain).await?;
    assert!(matches!(&told, Told::Record { number: 4, data } if data == b"before"));
    let Told::Devices(listed) = next(&mut brain).await? else {
        return Err("no devices".into());
    };
    let [device] = listed.as_slice() else {
        return Err("not one device".into());
    };
    assert_eq!(
        (device.name.as_str(), device.description.as_str()),
        ("desk.shell", "the shell of the desk")
    );
    let Told::Input(input) = next(&mut brain).await? else {
        return Err("no input".into());
    };
    assert!(matches!(&input.what, Inputted::Said { text, .. } if text == "list the files"));
    assert!(matches!(
        next(&mut brain).await?,
        Told::Ready { next_record: 5 }
    ));
    assert!(matches!(next(&mut brain).await?, Told::CaughtUp));

    let key = brain.key()?;
    assert_eq!(key.to_string(), "a-9");
    let start = Start {
        script: "ls".to_owned(),
        ..Start::default()
    };
    let request = Request::new(key.clone(), device, "start", start.encode_to_vec());
    brain.send(request).await?;
    let W::Act(act) = core.sure.hear().await? else {
        return Err("no act".into());
    };
    let name = act.key.ok_or("no key")?;
    assert_eq!(
        (act.device, act.r#type, name.origin, name.number, act.epoch),
        (7, 1, ORIGIN, 9, 3)
    );

    core.sure
        .say(W::Piece(wire::Piece {
            key: Some(name),
            data: b"a.txt\n".to_vec(),
            ..wire::Piece::default()
        }))
        .await?;
    let told = next(&mut brain).await?;
    let Told::Action {
        news: News::Output { data, .. },
        ..
    } = told
    else {
        return Err(format!("no output: {told:?}").into());
    };
    assert_eq!(command::read_output(&data)?.as_ref(), b"a.txt\n");
    let W::Reached(reached) = core.sure.hear().await? else {
        return Err("the piece is not said taken".into());
    };
    assert_eq!(reached.position, 6);

    brain.cancel(&key).await?;
    assert!(matches!(core.urgent.hear().await?, W::Stop(_)));
    assert!(matches!(core.sure.hear().await?, W::Stop(_)));

    // A name that the brain wrote down before a new start is not given out again.
    brain.ask(&"a-14".parse()?, 0).await?;
    assert!(matches!(core.sure.hear().await?, W::Ask(_)));
    assert_eq!(brain.key()?.to_string(), "a-15");

    brain
        .write_record(5, b"after", &[2], std::slice::from_ref(&key))
        .await?;
    let W::Keep(keep) = core.sure.hear().await? else {
        return Err("no write".into());
    };
    assert_eq!(
        (keep.number, keep.inputs, keep.settles.len(), keep.more),
        (5, vec![2], 1, false)
    );
    core.sure
        .say(W::Kept(wire::Kept {
            number: 5,
            kept: true,
            ..wire::Kept::default()
        }))
        .await?;
    assert!(matches!(
        next(&mut brain).await?,
        Told::Stored(Write::Record(5))
    ));
    Ok(())
}

#[tokio::test]
async fn a_large_write_goes_in_words_that_the_core_takes() -> Result<(), Failed> {
    let (brain, mut core, _) = open(256).await?;
    let data = vec![1_u8; 1000];
    brain.write_snapshot(3, &data).await?;
    let mut whole = Vec::new();
    loop {
        let W::Keep(keep) = core.sure.hear().await? else {
            return Err("no write".into());
        };
        assert!(keep.snapshot && keep.number == 3);
        assert!(
            wire::Word {
                word: Some(W::Keep(keep.clone()))
            }
            .encoded_len()
                <= 256
        );
        whole.extend(keep.data);
        if !keep.more {
            break;
        }
    }
    assert_eq!(whole, data);
    Ok(())
}

#[tokio::test]
async fn a_state_in_many_words_is_read_and_written_whole() -> Result<(), Failed> {
    let (mut brain, mut core, _) = open(256).await?;
    let state = vec![3_u8; 1000];
    let (first, rest) = state.split_at(200);
    for (data, more) in [(first, true), (rest, false)] {
        core.sure
            .say(W::Recall(wire::Recall {
                number: 1,
                data: data.to_vec(),
                more,
                ..wire::Recall::default()
            }))
            .await?;
    }
    let told = next(&mut brain).await?;
    assert!(matches!(&told, Told::Record { number: 1, data } if *data == state));

    brain.write_record(2, &state, &[7], &[]).await?;
    let mut written = Vec::new();
    loop {
        let W::Keep(keep) = core.sure.hear().await? else {
            return Err("no write".into());
        };
        assert!(!keep.snapshot && keep.number == 2);
        // With the last word alone.
        assert_eq!(keep.inputs.is_empty(), keep.more);
        written.extend(keep.data);
        if !keep.more {
            assert_eq!(keep.inputs, [7]);
            break;
        }
    }
    assert_eq!(written, state);
    Ok(())
}

#[tokio::test]
async fn what_became_of_an_action_is_told_as_the_core_says_it() -> Result<(), Failed> {
    use wire::report::What;

    let (mut brain, mut core, _) = open(1 << 20).await?;
    let name = wire::Key {
        origin: ORIGIN,
        number: 1,
    };
    let not_started = What::NotStarted(wire::NotStarted {
        why: wire::Why::Halted.into(),
        text: "halted".to_owned(),
    });
    let ended = What::Ended(wire::Ended {
        outcome: wire::Outcome::Stopped.into(),
        why: wire::Why::Halt.into(),
        text: "a sentence".to_owned(),
        reached: Some(3),
        ..wire::Ended::default()
    });
    for what in [not_started, ended] {
        core.sure
            .say(W::Report(wire::Report {
                key: Some(name),
                what: Some(what),
                ..wire::Report::default()
            }))
            .await?;
    }

    let told = next(&mut brain).await?;
    assert!(
        matches!(
            &told,
            Told::Action { news: News::NotStarted { why: Why::Halted, text }, .. } if text == "halted"
        ),
        "{told:?}"
    );
    let Told::Action {
        news: News::Ended(end),
        ..
    } = next(&mut brain).await?
    else {
        return Err("no end".into());
    };
    assert_eq!(
        (end.outcome, end.why, end.text.as_str(), end.reached),
        (Outcome::Stopped, Why::Halt, "a sentence", Some(3))
    );
    Ok(())
}
