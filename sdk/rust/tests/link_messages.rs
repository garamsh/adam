//! What a part of a Link reads and writes by the numbers and the messages of that contract: the
//! arguments of an action, the key it names another one with, and bytes that flow.

use std::error::Error;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::time::Duration;

use adam_link::word::Word as W;
use adam_link::{self as wire, Word};
use adam_sdk::connection::{Connection, Event, Program};
use adam_sdk::device::{Kind, Observation, Offer, Unit};
use adam_sdk::key::Key;
use adam_sdk::kinds::{command, messages, tools};
use adam_sdk::link::Link;
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;

type Failed = Box<dyn Error>;

/// The core's end of the socket of ordinary words.
struct Core(UnixStream);

impl Core {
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
}

#[tokio::test]
async fn reads_the_arguments_and_gives_bytes() -> Result<(), Failed> {
    let (main, core) = StdUnixStream::pair()?;
    let (halt, _urgent) = StdUnixStream::pair()?;
    core.set_nonblocking(true)?;
    let mut core = Core(UnixStream::from_std(core)?);

    let part = tokio::spawn(async move {
        let program = Program {
            name: "part".to_owned(),
            version: "1".to_owned(),
        };
        let kinds = vec![Kind::common(command::KIND).map_err(|error| error.to_string())?];
        let link = Link::words(main, halt).map_err(|error| error.to_string())?;
        let mut connection = Connection::open(link, program, kinds)
            .await
            .map_err(|error| error.to_string())?;
        let shell = Offer {
            number: 1,
            name: "shell".to_owned(),
            kind: command::KIND.to_owned(),
            ..Offer::default()
        };
        let unit = Unit {
            name: "desk".to_owned(),
            devices: vec![shell],
            ..Unit::default()
        };
        connection
            .register(unit)
            .await
            .map_err(|error| error.to_string())?;
        loop {
            let event = connection.next().await.map_err(|error| error.to_string())?;
            let Event::Act(action) = event else { continue };
            // The core's word gives no time to start by, so there is none to be over.
            assert!(action.start_before.since(connection.now()) > Duration::from_secs(3600));
            let signal = messages::command::Signal::decode(action.arguments.clone())
                .map_err(|error| error.to_string())?;
            let named = Key::numbered(signal.origin, signal.number);
            connection
                .reporter()
                .bytes(&action.sending, 7, format!("{named}").into())
                .await
                .map_err(|error| error.to_string())?;
            // Until the test has heard it.
            connection.next().await.map_err(|error| error.to_string())?;
            return Ok::<_, String>(action.sending.key().clone());
        }
    });

    let W::Hello(_) = core.hear().await? else {
        return Err("no hello".into());
    };
    core.say(W::Hello(wire::Hello {
        versions: vec![1],
        max_word: 1 << 20,
        lost_after_ms: 60_000,
        now_us: 1000,
        room: 1 << 20,
        can: vec![wire::Addition::Flow.into()],
        ..wire::Hello::default()
    }))
    .await?;
    let W::Register(register) = core.hear().await? else {
        return Err("no unit".into());
    };
    let number = register.unit.ok_or("no unit")?.number;
    core.say(W::Registered(wire::Registered {
        unit: number,
        mark: 42,
        epoch: 1,
        taken: true,
        ..wire::Registered::default()
    }))
    .await?;
    let signal = messages::command::Signal {
        origin: 0xab,
        number: 0x1c,
        signal: "INT".to_owned(),
    };
    core.say(W::Act(wire::Act {
        device: 1,
        r#type: messages::command::action::SIGNAL,
        key: Some(wire::Key {
            origin: 0xa,
            number: 3,
        }),
        retry: 1,
        arguments: signal.encode_to_vec(),
        epoch: 1,
        ..wire::Act::default()
    }))
    .await?;
    let W::Piece(piece) = core.hear().await? else {
        return Err("no piece".into());
    };
    assert_eq!(
        (piece.position, piece.count, piece.data.as_slice()),
        (7, 5, b"ab-1c".as_slice())
    );
    core.say(W::Bye(wire::Bye::default())).await?;
    assert!(part.await?.unwrap_err().starts_with("the core refused the"));
    Ok(())
}

#[tokio::test]
async fn says_a_long_event_in_several_words() -> Result<(), Failed> {
    const MOST: usize = 256;
    let (main, core) = StdUnixStream::pair()?;
    let (halt, _urgent) = StdUnixStream::pair()?;
    core.set_nonblocking(true)?;
    let mut core = Core(UnixStream::from_std(core)?);
    let data: Vec<u8> = (0..=u8::MAX).cycle().take(3 * MOST).collect();

    let said = data.clone();
    let part = tokio::spawn(async move {
        let program = Program {
            name: "part".to_owned(),
            version: "1".to_owned(),
        };
        let kinds = vec![Kind::common(tools::KIND).map_err(|error| error.to_string())?];
        let link = Link::words(main, halt).map_err(|error| error.to_string())?;
        let mut connection = Connection::open(link, program, kinds)
            .await
            .map_err(|error| error.to_string())?;
        let server = Offer {
            number: 1,
            name: "tools".to_owned(),
            kind: tools::KIND.to_owned(),
            ..Offer::default()
        };
        let unit = Unit {
            name: "web".to_owned(),
            devices: vec![server],
            ..Unit::default()
        };
        connection
            .register(unit)
            .await
            .map_err(|error| error.to_string())?;
        // Until the unit is registered.
        connection.next().await.map_err(|error| error.to_string())?;
        let list = Observation::new(1, tools::LIST, 1, connection.now(), said);
        connection
            .reporter()
            .observe(list)
            .await
            .map_err(|error| error.to_string())?;
        // Until the test has heard it.
        connection.next().await.map_err(|error| error.to_string())?;
        Ok::<_, String>(())
    });

    let W::Hello(_) = core.hear().await? else {
        return Err("no hello".into());
    };
    core.say(W::Hello(wire::Hello {
        versions: vec![1],
        max_word: u32::try_from(MOST)?,
        lost_after_ms: 60_000,
        now_us: 1000,
        ..wire::Hello::default()
    }))
    .await?;
    let W::Register(register) = core.hear().await? else {
        return Err("no unit".into());
    };
    core.say(W::Registered(wire::Registered {
        unit: register.unit.ok_or("no unit")?.number,
        epoch: 1,
        taken: true,
        ..wire::Registered::default()
    }))
    .await?;
    let mut heard = Vec::new();
    loop {
        let W::Event(event) = core.hear().await? else {
            return Err("no event".into());
        };
        assert_eq!((event.device, event.sequence), (1, 1));
        let more = event.more;
        heard.extend_from_slice(&event.data);
        let word = Word {
            word: Some(W::Event(event)),
        };
        assert!(word.encoded_len() <= MOST);
        if !more {
            break;
        }
    }
    assert_eq!(heard, data);
    core.say(W::Bye(wire::Bye::default())).await?;
    assert!(part.await?.unwrap_err().starts_with("the core refused the"));
    Ok(())
}
