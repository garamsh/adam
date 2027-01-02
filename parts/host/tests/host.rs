//! The part against a core that speaks the Link contract, played by hand over its two sockets.

use std::error::Error;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::time::Duration;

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

const ORIGIN: u64 = 0xa;

fn key(number: u64) -> Option<wire::Key> {
    Some(wire::Key {
        origin: ORIGIN,
        number,
    })
}

#[tokio::test]
async fn a_text_said_is_done_and_the_unit_is_not_of_this_machine() -> Result<(), Failed> {
    use wire::report::What;

    let (end, mut core) = link()?;
    let _running = tokio::spawn(adam_host::run(end));

    let W::Hello(_) = core.sure.hear().await? else {
        return Err("no hello".into());
    };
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
    assert_eq!((unit.name.as_str(), unit.mark), ("", 0));
    assert_eq!(unit.reach(), wire::Reach::Elsewhere);
    let [device] = register.devices.as_slice() else {
        return Err("not one device".into());
    };
    assert_eq!((device.number, device.name.as_str()), (1, "text"));
    core.sure
        .say(W::Registered(wire::Registered {
            unit: unit.number,
            mark: 42,
            epoch: 1,
            taken: true,
            ..wire::Registered::default()
        }))
        .await?;

    let say = adam_kinds::text::Say {
        text: "hello".to_owned(),
        ..adam_kinds::text::Say::default()
    };
    core.sure
        .say(W::Act(wire::Act {
            device: 1,
            r#type: 1,
            key: key(1),
            retry: 1,
            arguments: say.encode_to_vec(),
            epoch: 1,
            ..wire::Act::default()
        }))
        .await?;
    let What::Ended(ended) = core.sure.report().await? else {
        return Err("no end".into());
    };
    assert_eq!(ended.outcome(), wire::Outcome::Done);

    // It kept nothing, so it says of one it is asked about that it did not start.
    core.sure
        .say(W::Ask(wire::Ask {
            key: key(2),
            retry: 1,
            device: 1,
            from: 0,
        }))
        .await?;
    assert!(matches!(core.sure.report().await?, What::NotStarted(_)));

    core.urgent
        .say(W::Stop(wire::Stop {
            what: Some(wire::stop::What::Halt(wire::StopAll::default())),
            epoch: 2,
        }))
        .await?;
    let W::Stopped(done) = core.urgent.hear().await? else {
        return Err("no stopped".into());
    };
    assert_eq!(done.epoch, 2);
    Ok(())
}
