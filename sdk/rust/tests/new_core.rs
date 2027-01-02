//! The example part, without one changed letter, against the new core (`core/linux`), with a part that uses
//! its device played by hand.

#[path = "example/part.rs"]
mod part;

use std::error::Error;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::Duration;

use adam_contract::command::v1beta1::Start;
use adam_core_decide::{Joined, Kind, Part};
use adam_core_linux::way::{Run, read_word, write_word};
use adam_link::word::Word as W;
use adam_link::{self as wire, Word};
use adam_sdk::link::Link;
use prost::Message;

type Failed = Box<dyn Error>;

const MOST: u32 = 1 << 20;

fn part(name: &str) -> Part {
    Part {
        name: name.to_owned(),
        joined: Joined::All,
        lost_after_ms: 60_000,
        away_after_ms: 20_000,
        shares_memory: false,
        remembers: false,
        asks_to_register: false,
        reach: adam_link::Reach::Unspecified,
        may_halt: false,
        unguarded: Vec::new(),
        trusted: Vec::new(),
    }
}

fn say(socket: &mut UnixStream, word: W) -> Result<(), Failed> {
    Ok(write_word(socket, &Word { word: Some(word) })?)
}

fn hear(socket: &mut UnixStream) -> Result<W, Failed> {
    let word = read_word(socket, MOST as usize)?;
    Ok(word.word.ok_or("an empty word")?)
}

#[test]
fn the_example_part_runs_on_the_new_core() -> Result<(), Failed> {
    let folder = tempfile::tempdir()?;
    let run = Run::open(folder.path(), |_| {
        Kind::parse(adam_kinds::command::KIND.package)
            .map(|kind| vec![kind])
            .map_err(|error| error.to_string())
    })?;
    let remote = run.remote();
    let core = thread::spawn(move || run.run(|_| {}));

    let (_, given) = remote.sockets(part("shell"))?;
    let computer = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let link = Link::words(given.sure, given.urgent)?;
            // It ends when the core does.
            let _ended = part::run(link, part::Memory::default()).await;
            Ok::<(), std::io::Error>(())
        })
    });

    let (_, mut user) = remote.sockets(part("brain"))?;
    user.sure.set_read_timeout(Some(Duration::from_secs(20)))?;
    say(
        &mut user.sure,
        W::Hello(wire::Hello {
            versions: vec![1],
            uses: vec![wire::Use {
                name: "desk".to_owned(),
                kind: adam_kinds::command::KIND.name.to_owned(),
                holds: true,
                can_lack: true,
            }],
            max_word: MOST,
            lost_after_ms: 60_000,
            room: MOST,
            // What a command prints comes in pieces.
            can: vec![wire::Addition::Flow.into()],
            ..wire::Hello::default()
        }),
    )?;
    let W::Hello(welcome) = hear(&mut user.sure)? else {
        return Err("no Hello".into());
    };

    let device = loop {
        let word = hear(&mut user.sure)?;
        if let W::Register(register) = word
            && let Some(device) = register.devices.first()
        {
            break device.clone();
        }
    };
    let start = Start {
        script: "hello".to_owned(),
        ..Start::default()
    };
    say(
        &mut user.sure,
        W::Act(wire::Act {
            device: device.number,
            r#type: 1,
            key: Some(wire::Key {
                origin: welcome.origin,
                number: 1,
            }),
            arguments: start.encode_to_vec(),
            epoch: device.epoch,
            start_before_us: welcome.now_us + 30_000_000,
            ..wire::Act::default()
        }),
    )?;
    let mut printed = Vec::new();
    loop {
        match hear(&mut user.sure)? {
            W::Piece(piece) => printed.extend_from_slice(&piece.data),
            W::Report(report) => match report.what {
                Some(wire::report::What::Ended(end)) => {
                    assert_eq!(end.outcome(), wire::Outcome::Done);
                    break;
                }
                Some(wire::report::What::Sent(_) | wire::report::What::Running(_)) => {}
                other => return Err(format!("not running or done: {other:?}").into()),
            },
            _ => {}
        }
    }
    assert_eq!(printed, b"hello");

    remote.end();
    core.join().map_err(|_| "the core panicked")??;
    computer.join().map_err(|_| "the part panicked")??;
    Ok(())
}
