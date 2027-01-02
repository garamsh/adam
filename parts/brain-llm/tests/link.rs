//! The brain over the Link contract, against a core played by hand. No model answers: the gateway
//! that the brain is given is not there.

use std::error::Error;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::time::Duration;

use adam_brain_llm::mind::{Config, Dev, Effect, Event, Mind, Names, Said};
use adam_brain_llm::provider::{Call, Reply, Stop, Usage};
use adam_brain_llm::{given, serve};
use adam_contract::text::v1beta1::{Attachment, Heard, Say};
use adam_kinds::skills;
use adam_kinds::tools::{Tool, ToolList};
use adam_link::word::Word as W;
use adam_link::{self as wire, Word};
use adam_sdk::connection::Program;
use adam_sdk::given::{Part, Value};
use adam_sdk::kinds::command;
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
        unregistered: Vec::new(),
    }))
    .await
}

async fn talk(core: &mut Socket) -> Result<(), Failed> {
    start(core).await?;
    let heard = Heard {
        text: "hello".to_owned(),
        attachments: vec![Attachment {
            media_type: "text/plain".to_owned(),
            name: "note".to_owned(),
            data: "inside the note".into(),
        }],
    };
    core.say(input(1, wire::input::What::Said(heard.encode_to_vec())))
        .await?;
    let kept = core
        .keeps_until(|word| matches!(word, W::Keep(keep) if keep.inputs == [1]))
        .await?;
    assert!(
        matches!(&kept, W::Keep(keep) if String::from_utf8_lossy(&keep.data).contains("inside the note")),
        "{kept:?}"
    );
    // The list of the server comes after what was said is written down, and the task waits for it.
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
    // The list of the server is in the start of the requests, which is written down first.
    core.keeps_until(|word| {
        matches!(word, W::Keep(keep) if String::from_utf8_lossy(&keep.data).contains("desk__find"))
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

/// Runs the brain against the core that `play` plays.
async fn against(play: impl AsyncFn(&mut Socket) -> Result<(), Failed>) -> Result<(), Failed> {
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
        played = play(&mut sure) => played,
    }
}

#[tokio::test]
async fn takes_what_is_said_acts_under_the_next_number_and_settles_the_end() -> Result<(), Failed> {
    against(talk).await
}

/// The records of a brain that has an answer with two commands and has sent neither.
fn two_calls() -> Vec<(u64, Vec<u8>)> {
    let mut mind = Mind::new(Config {
        model: "m".to_owned(),
        window: 100_000,
        max_tokens: 1_000,
        instructions: String::new(),
        max_steps: 0,
        max_cost: 0,
        max_time: Duration::ZERO,
        max_command: Duration::ZERO,
        results_folder: String::new(),
        programs: Vec::new(),
        visible_tools: Vec::new(),
        price: [0; 4],
        parts_wait: Duration::from_secs(10),
    });
    let mut records = Vec::new();
    let call = |id: &str| Call {
        id: id.to_owned(),
        name: "run".to_owned(),
        input: r#"{"command":"true"}"#.to_owned(),
    };
    let mut events = vec![
        Event::Answered {
            answer: Ok(Reply {
                raw: "raw".to_owned(),
                text: String::new(),
                calls: vec![call("a"), call("b")],
                stop: Stop::Done,
            }),
            used: Usage::default(),
            jitter: 0.0,
        },
        Event::Input {
            number: 1,
            said: Said::Words {
                source: "person".to_owned(),
                trusted: true,
                text: "go".to_owned(),
            },
        },
        Event::Devices(vec![Dev {
            name: "pc".to_owned(),
            kind: command::KIND.to_owned(),
        }]),
        Event::CaughtUp,
        Event::Started {
            next_record: 1,
            unregistered: Vec::new(),
        },
    ];
    let mut answer = events.remove(0);
    while let Some(event) = events.pop() {
        let mut next = vec![event];
        while let Some(event) = next.pop() {
            for effect in mind.step(&Unnamed, Duration::from_secs(1), event) {
                match effect {
                    Effect::Write { number, data, .. } => {
                        if data.starts_with(br#"{"Intent""#) {
                            return records;
                        }
                        records.push((number, data));
                        next.push(Event::Stored(number));
                    }
                    Effect::Ask(_) => {
                        events.insert(0, std::mem::replace(&mut answer, Event::Timer));
                    }
                    _ => {}
                }
            }
        }
    }
    records
}

struct Unnamed;

impl Names for Unnamed {
    fn call(&self, record: u64, call: usize, _step: u32) -> Option<String> {
        Some(format!("{record}-{call}"))
    }

    fn text(&self, record: u64) -> Option<String> {
        Some(record.to_string())
    }
}

async fn run_two(core: &mut Socket) -> Result<(), Failed> {
    let records = two_calls();
    let next_record = records.last().ok_or("no records")?.0 + 1;
    let W::Hello(hello) = core.hear().await? else {
        return Err("no hello".into());
    };
    let used = hello.uses.iter().find(|used| used.kind.contains("command"));
    let kind = used.ok_or("no use of the command kind")?.kind.clone();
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
    for (number, data) in records {
        core.say(W::Recall(wire::Recall {
            number,
            data,
            ..wire::Recall::default()
        }))
        .await?;
    }
    core.say(W::Register(wire::Register {
        unit: Some(wire::Unit {
            number: 1,
            name: "desk".to_owned(),
            ..wire::Unit::default()
        }),
        devices: vec![wire::Device {
            number: 9,
            name: "pc".to_owned(),
            kind: Some(wire::Kind {
                name: kind,
                ..wire::Kind::default()
            }),
            state: wire::DeviceState::Ready.into(),
            epoch: 1,
            ..wire::Device::default()
        }],
        more: false,
    }))
    .await?;
    core.say(W::Ready(wire::Ready {
        next_record,
        next_action: 5,
        unregistered: Vec::new(),
    }))
    .await?;
    for number in [5, 6] {
        let W::Act(act) = core.keeps_until(|word| matches!(word, W::Act(_))).await? else {
            return Err("no act".into());
        };
        let key = act.key.ok_or("no key")?;
        assert_eq!(key.number, number);
        core.say(W::Report(wire::Report {
            key: Some(key),
            what: Some(wire::report::What::Ended(wire::Ended {
                outcome: wire::Outcome::Done.into(),
                detail: command::Ran::default().encode().to_vec(),
                ..wire::Ended::default()
            })),
            ..wire::Report::default()
        }))
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn each_call_goes_out_under_its_own_number() -> Result<(), Failed> {
    against(run_two).await
}

#[tokio::test]
async fn a_brain_that_lacks_what_it_needs_does_not_start() -> Result<(), Failed> {
    let model = |provider: &str| {
        let model = [
            ("provider", Value::Text(provider.to_owned())),
            ("name", Value::Text("m".to_owned())),
            ("window_tokens", Value::Number(100_000.0)),
            ("max_answer_tokens", Value::Number(1_000.0)),
        ];
        let model = model.map(|(name, value)| (name.to_owned(), value));
        Value::List(vec![Value::Map(model.into_iter().collect())])
    };
    let gateway = Some("/nowhere/gateway");
    for (settings, gateway, expected) in [
        (vec![], gateway, "no model"),
        (vec![("models", model("other"))], gateway, "no model"),
        (vec![("models", model("anthropic"))], None, "no gateway"),
    ] {
        let part = Part {
            name: "mind".to_owned(),
            settings: settings
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
            endpoints: gateway
                .map(|path| ("gateway".to_owned(), path.to_owned()))
                .into_iter()
                .collect(),
            ..Part::default()
        };
        let (main, _sure) = socket()?;
        let (halt, _urgent) = socket()?;
        let program = Program {
            name: "brain".to_owned(),
            version: "0".to_owned(),
        };
        let link = Link::words(main, halt)?;
        let given = given(part)?;
        let ended = timeout(Duration::from_secs(30), serve(link, program, &given, "key")).await?;
        let refused = ended.err().ok_or("the brain started")?.to_string();
        assert!(refused.contains(expected), "{refused}");
    }
    Ok(())
}

/// A brain that starts while the body is halted and holds words that wait for the model, with no
/// input to come that would end the halt.
async fn halted_then_resumed(core: &mut Socket) -> Result<(), Failed> {
    let mut mind = Mind::new(Config {
        model: "m".to_owned(),
        window: 100_000,
        max_tokens: 1_000,
        instructions: String::new(),
        max_steps: 0,
        max_cost: 0,
        max_time: Duration::ZERO,
        max_command: Duration::ZERO,
        results_folder: String::new(),
        programs: Vec::new(),
        visible_tools: Vec::new(),
        price: [0; 4],
        parts_wait: Duration::from_secs(10),
    });
    let words = Said::Words {
        source: "person".to_owned(),
        trusted: true,
        text: "go".to_owned(),
    };
    let mut records = Vec::new();
    for event in [
        Event::Started {
            next_record: 1,
            unregistered: Vec::new(),
        },
        Event::CaughtUp,
        Event::Input {
            number: 1,
            said: words,
        },
    ] {
        for effect in mind.step(&Unnamed, Duration::from_secs(1), event) {
            if let Effect::Write { number, data, .. } = effect {
                records.push((number, data));
            }
        }
    }
    let W::Hello(hello) = core.hear().await? else {
        return Err("no hello".into());
    };
    let text = hello.uses.iter().find(|used| used.kind.contains("text"));
    let kind = text.ok_or("no use of the text kind")?.kind.clone();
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
    let next_record = records.last().ok_or("no records")?.0 + 1;
    for (number, data) in records {
        core.say(W::Recall(wire::Recall {
            number,
            data,
            ..wire::Recall::default()
        }))
        .await?;
    }
    let register = |state: wire::DeviceState| {
        W::Register(wire::Register {
            unit: Some(wire::Unit {
                number: 1,
                name: "desk".to_owned(),
                ..wire::Unit::default()
            }),
            devices: vec![wire::Device {
                number: 7,
                name: "chat".to_owned(),
                kind: Some(wire::Kind {
                    name: kind.clone(),
                    ..wire::Kind::default()
                }),
                state: state.into(),
                epoch: 1,
                ..wire::Device::default()
            }],
            more: false,
        })
    };
    core.say(register(wire::DeviceState::Halted)).await?;
    core.say(W::Ready(wire::Ready {
        next_record,
        next_action: 5,
        unregistered: Vec::new(),
    }))
    .await?;
    core.say(register(wire::DeviceState::Ready)).await?;
    core.keeps_until(|word| {
        matches!(word, W::Keep(keep) if String::from_utf8_lossy(&keep.data).contains("Asking"))
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn asks_the_model_once_a_halt_that_it_started_in_is_over() -> Result<(), Failed> {
    against(halted_then_resumed).await
}

/// A source of skills of the device `number`, and its list with one skill of the id `id`.
fn source(number: u32, name: &str, kind: &str) -> wire::Device {
    wire::Device {
        number,
        name: name.to_owned(),
        kind: Some(wire::Kind {
            name: kind.to_owned(),
            ..wire::Kind::default()
        }),
        state: wire::DeviceState::Ready.into(),
        epoch: 1,
        ..wire::Device::default()
    }
}

fn list(device: u32, id: &str, trusted: bool) -> W {
    let list = skills::SkillList {
        skills: vec![skills::Skill {
            id: id.to_owned(),
            name: id.to_owned(),
            summary: "For it.".to_owned(),
            from: "folder".to_owned(),
        }],
        ..skills::SkillList::default()
    };
    W::Event(wire::Event {
        device,
        stream: skills::stream::SKILLS,
        sequence: 1,
        at_us: 1000,
        trusted,
        data: list.encode_to_vec(),
        ..wire::Event::default()
    })
}

async fn two_sources(core: &mut Socket) -> Result<(), Failed> {
    start(core).await?;
    let kind = skills::KIND.name;
    core.say(W::Register(wire::Register {
        devices: vec![
            source(9, "ours.skills", kind),
            source(10, "theirs.skills", kind),
        ],
        ..wire::Register::default()
    }))
    .await?;
    core.say(list(9, "kept", true)).await?;
    core.say(list(10, "dropped", false)).await?;
    let heard = Heard {
        text: "go".to_owned(),
        ..Heard::default()
    };
    core.say(input(1, wire::input::What::Said(heard.encode_to_vec())))
        .await?;
    let prefix = |word: &W| match word {
        W::Keep(keep) => String::from_utf8_lossy(&keep.data).contains("\"Prefix\""),
        _ => false,
    };
    let W::Keep(keep) = core.keeps_until(prefix).await? else {
        return Err("no start".into());
    };
    let start = String::from_utf8_lossy(&keep.data).into_owned();
    assert!(start.contains("ours__kept"), "{start}");
    assert!(!start.contains("dropped"), "{start}");
    Ok(())
}

#[tokio::test]
async fn only_the_skills_of_a_trusted_source_are_named() -> Result<(), Failed> {
    against(two_sources).await
}
