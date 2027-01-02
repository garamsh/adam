//! The example part against a core that the test plays by hand, over Unix sockets and over the
//! channel inside one program.

#[path = "example/part.rs"]
mod part;

use std::error::Error;
use std::os::unix::net::UnixStream;

use adam_contract::command::v1beta1::Start;
use adam_contract::core::v1beta1::{ActionContent, Outcome};
use adam_contract::plugin::v1beta1::{
    Act, AskOpen, Envelope, Halt, OpenSending, UnitRegistered, Welcome, action_report::Report,
    core_to_plugin, halt_to_core, halt_to_plugin, open_answer::Answer, plugin_to_core,
};
use adam_sdk::link::{CoreEnd, Link};
use prost::Message;

type Failed = Box<dyn Error>;

#[derive(Clone, Copy)]
enum Over {
    Sockets,
    InProgram,
}

fn link(over: Over) -> Result<(Link, CoreEnd), Failed> {
    Ok(match over {
        Over::InProgram => Link::in_program(),
        Over::Sockets => {
            let (main, core_main) = UnixStream::pair()?;
            let (halt, core_halt) = UnixStream::pair()?;
            (
                Link::unix(main, halt)?,
                CoreEnd::unix(core_main, core_halt)?,
            )
        }
    })
}

async fn hear(core: &mut CoreEnd) -> Result<plugin_to_core::Message, Failed> {
    Ok(core.hear().await?.ok_or("the part ended")?)
}

async fn report(core: &mut CoreEnd) -> Result<Report, Failed> {
    match hear(core).await? {
        plugin_to_core::Message::ActionReport(report) => Ok(report.report.ok_or("empty")?),
        other => Err(format!("not a report: {other:?}").into()),
    }
}

/// Welcomes the part, takes its unit and gives its device the number 5.
async fn greet(core: &mut CoreEnd) -> Result<(), Failed> {
    hear(core).await?;
    core.say(core_to_plugin::Message::Welcome(Welcome {
        run_id: "run".to_owned(),
        now_ns: 1000,
        ping_every_ms: 2000,
        lost_after_ms: 60_000,
        features: Vec::new(),
    }))
    .await?;
    let plugin_to_core::Message::RegisterUnit(unit) = hear(core).await? else {
        return Err("no unit".into());
    };
    let named: Vec<_> = unit.devices.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(named, ["desk.shell"]);
    core.say(core_to_plugin::Message::UnitRegistered(UnitRegistered {
        unit: unit.unit,
        device_numbers: vec![5],
        epoch: 1,
        slot_readers: 1,
    }))
    .await?;
    Ok(())
}

async fn act(core: &mut CoreEnd, key: &str, script: &str) -> Result<(), Failed> {
    let start = Start {
        script: script.to_owned(),
        ..Start::default()
    };
    let content = ActionContent {
        device: "desk.shell".to_owned(),
        r#type: "start".to_owned(),
        arguments: start.encode_to_vec().into(),
        observation: 0,
    };
    let content = content.encode_to_vec().into();
    let envelope = Envelope {
        run_id: "run".to_owned(),
        device_number: 5,
        epoch: 1,
        expires_ns: i64::MAX,
        repeat_key: key.to_owned(),
        sending: 1,
    };
    let act = Act {
        content,
        envelope: Some(envelope),
    };
    Ok(core.say(core_to_plugin::Message::Act(act)).await?)
}

async fn registers_acts_streams_halts_and_comes_back(over: Over) -> Result<(), Failed> {
    let memory = part::Memory::default();
    let (end, mut core) = link(over)?;
    let running = tokio::spawn(part::run(end, memory.clone()));
    greet(&mut core).await?;

    act(&mut core, "a-1", "hello").await?;
    let first = report(&mut core).await?;
    assert!(matches!(first, Report::Running(_)), "{first:?}");
    let Report::Output(output) = report(&mut core).await? else {
        return Err("no output".into());
    };
    assert_eq!((output.offset, output.next_offset), (0, 5));
    let Report::Ended(ended) = report(&mut core).await? else {
        return Err("no end".into());
    };
    assert_eq!(ended.outcome(), Outcome::Done);

    act(&mut core, "a-2", "wait").await?;
    assert!(matches!(report(&mut core).await?, Report::Running(_)));
    assert!(matches!(report(&mut core).await?, Report::Output(_)));
    let halt = halt_to_plugin::Message::Halt(Halt { epoch: 2 });
    core.halt(halt).await?;
    let Report::Ended(ended) = report(&mut core).await? else {
        return Err("no end".into());
    };
    assert_eq!(ended.outcome(), Outcome::Cancelled);
    let Some(halt_to_core::Message::HaltDone(done)) = core.hear_halt().await? else {
        return Err("no halt done".into());
    };
    assert_eq!(done.epoch, 2);

    // Killed, and started again with what the computer remembers.
    running.abort();
    drop(running.await);
    let (end, mut core) = link(over)?;
    let _again = tokio::spawn(part::run(end, memory));
    greet(&mut core).await?;
    let sending = |key: &str| OpenSending {
        repeat_key: key.to_owned(),
        sending: 1,
        device: "desk.shell".to_owned(),
        r#type: "start".to_owned(),
        output_from: 0,
    };
    core.say(core_to_plugin::Message::AskOpen(AskOpen {
        unit: "desk".to_owned(),
        sendings: vec![sending("a-1"), sending("a-9")],
    }))
    .await?;
    let mut answers = Vec::new();
    for _ in 0..2 {
        let plugin_to_core::Message::OpenAnswer(answer) = hear(&mut core).await? else {
            return Err("no answer".into());
        };
        answers.push(answer.answer.ok_or("empty")?);
    }
    assert!(matches!(
        answers.as_slice(),
        [Answer::Ended(_), Answer::NotStarted(_)]
    ));
    Ok(())
}

#[tokio::test]
async fn over_unix_sockets() -> Result<(), Failed> {
    registers_acts_streams_halts_and_comes_back(Over::Sockets).await
}

#[tokio::test]
async fn over_the_channel_inside_one_program() -> Result<(), Failed> {
    registers_acts_streams_halts_and_comes_back(Over::InProgram).await
}
