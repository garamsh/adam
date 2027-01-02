//! The brain over the Link contract, against a core played by hand. No model answers: the gateway
//! that the brain is given is not there.

use std::error::Error;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::time::Duration;

use adam_brain_llm::{given, serve};
use adam_contract::text::v1beta1::{Heard, Say};
use adam_kinds::tools::{Tool, ToolList};
use adam_link::word::Word as W;
use adam_link::{self as wire, Word};
use adam_sdk::connection::Program;
use adam_sdk::given::{Part, Value};
use adam_sdk::link::Link;
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;

type Failed = Box<dyn Error>;

const ORIGIN: u64 = 0xa;

/// The core's end of one socket.
struct Socket(UnixStream);

impl Socket {
    async fn say(&mut self, word: W) -> Result<(), Failed> {
        let word = Word { word: Some(word) }.encode_to_vec();
        self.0.write_u32(u32::try_from(word.len())?).await?;
        Ok(self.0.write_all(&word).await?)
    }

    async fn hear(&mut self) -> Result<W, Failed> {
        loop {
            let length = timeout(Duration::from_secs(30), self.0.read_u32()).await??;
            let mut bytes = vec![0; usize::try_from(length)?];
            self.0.read_exact(&mut bytes).await?;
            match Word::decode(bytes.as_slice())?.word {
                Some(W::Alive(_)) => {}
                word => return Ok(word.ok_or("an empty word")?),
            }
        }
    }

    /// Hears words, and answers each write that it is on the disk, until one that `wanted` takes.
    async fn keeps_until(&mut self, wanted: impl Fn(&W) -> bool) -> Result<W, Failed> {
        loop {
            let word = self.hear().await?;
            if let W::Keep(keep) = &word
                && !keep.more
            {
                self.say(W::Kept(wire::Kept {
                    number: keep.number,
                    snapshot: keep.snapshot,
                    kept: true,
                    ..wire::Kept::default()
                }))
                .await?;
            }
            if wanted(&word) {
                return Ok(word);
            }
        }
    }
}

fn socket() -> Result<(StdUnixStream, Socket), Failed> {
    let (part, core) = StdUnixStream::pair()?;
    core.set_nonblocking(true)?;
    Ok((part, Socket(UnixStream::from_std(core)?)))
}

fn input(number: u64, what: wire::input::What) -> W {
    W::Input(wire::Input {
        number,
        source: "person".to_owned(),
        trusted: true,
        what: Some(what),
        ..wire::Input::default()
    })
}

/// A core with a text device and a tool server, up to `Ready`.
async fn start(core: &mut Socket) -> Result<(), Failed> {
    let W::Hello(hello) = core.hear().await? else {
        return Err("no hello".into());
    };
    let text = hello.uses.iter().find(|used| used.kind.contains("text"));
    let kind = text.ok_or("no use of the text kind")?.kind.clone();
    let tools = hello.uses.iter().find(|used| used.kind.contains("tools"));
    let tools = tools.ok_or("no use of the tools kind")?.kind.clone();
    core.say(W::Hello(wire::Hello {
        versions: vec![1],
        max_word: 1 << 20,
        lost_after_ms: 60_000,
        now_us: 1000,
        origin: ORIGIN,
        room: 1 << 20,
        ..wire::Hello::default()
    }))
    .await?;
    core.say(W::Register(wire::Register {
        unit: Some(wire::Unit {
            number: 1,
            name: "desk".to_owned(),
            ..wire::Unit::default()
        }),
        devices: vec![
            wire::Device {
                number: 8,
                name: "web".to_owned(),
                kind: Some(wire::Kind {
                    name: tools,
                    ..wire::Kind::default()
                }),
                state: wire::DeviceState::Ready.into(),
                epoch: 1,
                ..wire::Device::default()
            },
            wire::Device {
                number: 7,
                name: "chat".to_owned(),
                kind: Some(wire::Kind {
                    name: kind,
                    ..wire::Kind::default()
                }),
                state: wire::DeviceState::Ready.into(),
                epoch: 3,
                ..wire::Device::default()
            },
        ],
        more: false,
    }))
    .await?;
    core.say(W::Ready(wire::Ready {
        next_record: 1,
        next_action: 5,
    }))
    .await
}

async fn talk(core: &mut Socket) -> Result<(), Failed> {
    start(core).await?;
    let tool = Tool {
        name: "find".to_owned(),
        description: "Finds.".to_owned(),
        ..Tool::default()
    };
    let list = ToolList {
        tools: vec![tool],
        left_out: 0,
    };
    core.say(W::Event(wire::Event {
        device: 8,
        stream: 1,
        sequence: 1,
        at_us: 2000,
        data: list.encode_to_vec(),
        ..wire::Event::default()
    }))
    .await?;
    let heard = Heard {
        text: "hello".to_owned(),
        ..Heard::default()
    };
    core.say(input(1, wire::input::What::Said(heard.encode_to_vec())))
        .await?;
    core.keeps_until(|word| matches!(word, W::Keep(keep) if keep.inputs == [1]))
        .await?;
    // The list of the server is in the start of the requests, which is written down first.
    core.keeps_until(|word| {
        matches!(word, W::Keep(keep) if String::from_utf8_lossy(&keep.data).contains("web__find"))
    })
    .await?;
    core.say(input(2, wire::input::What::Cancel(wire::Cancel::default())))
        .await?;

    let W::Act(act) = core.keeps_until(|word| matches!(word, W::Act(_))).await? else {
        return Err("no act".into());
    };
    let key = act.key.ok_or("no key")?;
    assert_eq!(
        (act.device, act.r#type, key.origin, key.number, act.epoch),
        (7, 1, ORIGIN, 5, 3)
    );
    let said = Say::decode(act.arguments.as_slice())?;
    assert!(said.text.starts_with("I stopped"), "{}", said.text);

    core.say(W::Report(wire::Report {
        key: Some(key),
        what: Some(wire::report::What::Ended(wire::Ended {
            outcome: wire::Outcome::Done.into(),
            ..wire::Ended::default()
        })),
        ..wire::Report::default()
    }))
    .await?;
    core.keeps_until(|word| matches!(word, W::Keep(keep) if keep.settles == [key]))
        .await?;
    Ok(())
}

#[tokio::test]
async fn takes_what_is_said_acts_under_the_next_number_and_settles_the_end() -> Result<(), Failed> {
    let (main, mut sure) = socket()?;
    // Kept open: a closed socket is a core that is lost.
    let (halt, _urgent) = socket()?;
    let model = Value::Map(
        [
            ("provider", Value::Text("anthropic".to_owned())),
            ("name", Value::Text("m".to_owned())),
            ("window_tokens", Value::Number(100_000.0)),
            ("max_answer_tokens", Value::Number(1_000.0)),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect(),
    );
    let given = given(Part {
        name: "mind".to_owned(),
        settings: [("models".to_owned(), Value::List(vec![model]))].into(),
        endpoints: [("gateway".to_owned(), "/nowhere/gateway".to_owned())].into(),
        ..Part::default()
    })?;
    let program = Program {
        name: "brain".to_owned(),
        version: "0".to_owned(),
    };
    let brain = serve(Link::words(main, halt)?, program, &given, "key");
    tokio::select! {
        ended = brain => Err(format!("the brain ended: {ended:?}").into()),
        talked = talk(&mut sure) => talked,
    }
}
