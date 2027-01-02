//! The example part, not changed, against a core that speaks the Link contract, played by hand over
//! its two sockets.

#[path = "example/part.rs"]
mod part;

use std::error::Error;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::time::Duration;

use adam_contract::command::v1beta1::Start;
use adam_link::word::Word as W;
use adam_link::{self as wire, Word};
use adam_sdk::link::Link;
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;

type Failed = Box<dyn Error>;

/// The core's end of one socket.
struct Socket(UnixStream);

impl Socket {
    async fn say(&mut self, word: W) -> Result<(), Failed> {
        let word = Word { word: Some(word) }.encode_to_vec();
        self.0.write_u32(u32::try_from(word.len())?).await?;
        Ok(self.0.write_all(&word).await?)
    }

    /// The next word that is not a sign of life.
    async fn hear(&mut self) -> Result<W, Failed> {
        loop {
            let length = timeout(Duration::from_secs(10), self.0.read_u32()).await??;
            let mut bytes = vec![0; usize::try_from(length)?];
            self.0.read_exact(&mut bytes).await?;
            match Word::decode(bytes.as_slice())?.word {
                Some(W::Alive(_)) => {}
                word => return Ok(word.ok_or("an empty word")?),
            }
        }
    }

    async fn report(&mut self) -> Result<wire::report::What, Failed> {
        match self.hear().await? {
            W::Report(report) => Ok(report.what.ok_or("an empty report")?),
            other => Err(format!("not a report: {other:?}").into()),
        }
    }
}

struct Core {
    sure: Socket,
    urgent: Socket,
}

fn link() -> Result<(Link, Core), Failed> {
    let pair = || -> Result<_, Failed> {
        let (part, core) = StdUnixStream::pair()?;
        core.set_nonblocking(true)?;
        Ok((part, Socket(UnixStream::from_std(core)?)))
    };
    let (main, sure) = pair()?;
    let (halt, urgent) = pair()?;
    Ok((Link::words(main, halt)?, Core { sure, urgent }))
}

/// Answers the `Hello`, takes the unit and its device. Returns the memory's mark.
async fn greet(core: &mut Core, known: u64) -> Result<u64, Failed> {
    let W::Hello(hello) = core.sure.hear().await? else {
        return Err("no hello".into());
    };
    assert_eq!(hello.versions, [1]);
    core.sure
        .say(W::Hello(wire::Hello {
            versions: vec![1],
            max_word: 1 << 20,
            lost_after_ms: 60_000,
            now_us: 1000,
            ..wire::Hello::default()
        }))
        .await?;
    let W::Register(register) = core.sure.hear().await? else {
        return Err("no unit".into());
    };
    let unit = register.unit.ok_or("no unit")?;
    assert_eq!((unit.name.as_str(), unit.mark), ("desk", known));
    let [device] = register.devices.as_slice() else {
        return Err("not one device".into());
    };
    assert_eq!((device.number, device.name.as_str()), (1, "shell"));
    let mark = if known == 0 { 42 } else { known };
    core.sure
        .say(W::Registered(wire::Registered {
            unit: unit.number,
            mark,
            epoch: 1,
            taken: true,
            ..wire::Registered::default()
        }))
        .await?;
    Ok(mark)
}

const ORIGIN: u64 = 0xa;

fn key(number: u64) -> Option<wire::Key> {
    Some(wire::Key {
        origin: ORIGIN,
        number,
    })
}

fn act(number: u64, script: &str) -> W {
    let start = Start {
        script: script.to_owned(),
        ..Start::default()
    };
    W::Act(wire::Act {
        device: 1,
        r#type: 1,
        key: key(number),
        retry: 1,
        arguments: start.encode_to_vec(),
        epoch: 1,
        ..wire::Act::default()
    })
}

#[tokio::test]
async fn registers_acts_streams_halts_and_comes_back() -> Result<(), Failed> {
    use wire::report::What;

    let memory = part::Memory::default();
    let (end, mut core) = link()?;
    let running = tokio::spawn(part::run(end, memory.clone()));
    let mark = greet(&mut core, 0).await?;

    core.sure.say(act(1, "hello")).await?;
    assert!(matches!(core.sure.report().await?, What::Running(_)));
    let W::Piece(piece) = core.sure.hear().await? else {
        return Err("no output".into());
    };
    assert_eq!(
        (piece.position, piece.count, piece.data.as_slice()),
        (0, 5, b"hello".as_slice())
    );
    let What::Ended(ended) = core.sure.report().await? else {
        return Err("no end".into());
    };
    assert_eq!(ended.outcome(), wire::Outcome::Done);

    // The same sending again is answered, and does not run again.
    core.sure.say(act(1, "hello")).await?;
    assert!(matches!(core.sure.report().await?, What::Ended(_)));

    core.sure.say(act(2, "wait")).await?;
    assert!(matches!(core.sure.report().await?, What::Running(_)));
    assert!(matches!(core.sure.hear().await?, W::Piece(_)));
    core.urgent
        .say(W::Stop(wire::Stop {
            what: Some(wire::stop::What::Halt(wire::StopAll::default())),
            epoch: 2,
        }))
        .await?;
    let What::Ended(ended) = core.sure.report().await? else {
        return Err("no end".into());
    };
    assert_eq!(
        (ended.outcome(), ended.why()),
        (wire::Outcome::Stopped, wire::Why::Halt)
    );
    let W::Stopped(done) = core.urgent.hear().await? else {
        return Err("no stopped".into());
    };
    assert_eq!(done.epoch, 2);

    // Of before the halt: it does not start.
    core.sure.say(act(3, "hello")).await?;
    let What::NotStarted(nothing) = core.sure.report().await? else {
        return Err("it started".into());
    };
    assert_eq!(nothing.why(), wire::Why::OldEpoch);

    // Killed, and started again with what the computer remembers.
    running.abort();
    drop(running.await);
    let (end, mut core) = link()?;
    let _again = tokio::spawn(part::run(end, memory));
    greet(&mut core, mark).await?;
    for number in [1, 9] {
        core.sure
            .say(W::Ask(wire::Ask {
                key: key(number),
                retry: 1,
                device: 1,
                from: 0,
            }))
            .await?;
    }
    assert!(matches!(core.sure.report().await?, What::Ended(_)));
    assert!(matches!(core.sure.report().await?, What::NotStarted(_)));
    Ok(())
}

#[tokio::test]
async fn a_new_session_stops_what_ran_and_offers_the_unit_again() -> Result<(), Failed> {
    use wire::report::What;

    let (end, mut core) = link()?;
    let _running = tokio::spawn(part::run(end, part::Memory::default()));
    let mark = greet(&mut core, 0).await?;
    core.sure.say(act(1, "wait")).await?;
    assert!(matches!(core.sure.report().await?, What::Running(_)));
    assert!(matches!(core.sure.hear().await?, W::Piece(_)));

    // The core begins anew. The part lets what ran go, and says Hello again.
    core.sure.say(W::Hello(wire::Hello::default())).await?;
    greet(&mut core, mark).await?;

    core.sure
        .say(W::Ask(wire::Ask {
            key: key(1),
            retry: 1,
            device: 1,
            from: 0,
        }))
        .await?;
    let What::Ended(ended) = core.sure.report().await? else {
        return Err("no end".into());
    };
    assert_eq!(ended.why(), wire::Why::SenderGone);
    Ok(())
}
