//! A session against a core that the test plays by hand.

use std::error::Error;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::time::Duration;

use adam_contract::command::v1alpha1::Start;
use adam_contract::core::v1alpha1::{ActionContent, EndReason};
use adam_contract::kind::Package;
use adam_contract::launcher::v1alpha1::{CoreToLauncher, List, core_to_launcher};
use adam_contract::plugin::v1alpha1::{
    Act, CoreToPlugin, DeviceOffer, Envelope, Halt, HaltToCore, HaltToPlugin, Hello, Ping,
    PluginToCore, RegisterUnit, Role, UnitRegistered, Welcome, action_report::Report,
    core_to_plugin, halt_to_core, halt_to_plugin, plugin_to_core,
};
use adam_sdk::channel::{Receiver, Sender, channel};
use adam_sdk::descriptors;
use adam_sdk::session::{CONTRACT, Event, Session, SessionError};
use prost::Message;
use tokio::net::UnixStream;

struct Core {
    out: Sender<CoreToPlugin>,
    from: Receiver<PluginToCore>,
    halt_out: Sender<HaltToPlugin>,
    halt_from: Receiver<HaltToCore>,
}

impl Core {
    async fn say(&mut self, message: core_to_plugin::Message) -> Result<(), Box<dyn Error>> {
        let message = Some(message);
        Ok(self.out.send(&CoreToPlugin { message }).await?)
    }

    async fn hear(&mut self) -> Result<plugin_to_core::Message, Box<dyn Error>> {
        let message = self.from.receive().await?.ok_or("the plugin ended")?;
        Ok(message.message.ok_or("an empty message")?)
    }

    async fn halt(&mut self, epoch: u64) -> Result<(), Box<dyn Error>> {
        let message = Some(halt_to_plugin::Message::Halt(Halt { epoch }));
        Ok(self.halt_out.send(&HaltToPlugin { message }).await?)
    }
}

async fn open(lost_after_ms: u32) -> Result<(Core, Session), Box<dyn Error>> {
    let (main, core_main) = StdUnixStream::pair()?;
    let (halt, core_halt) = StdUnixStream::pair()?;
    core_main.set_nonblocking(true)?;
    core_halt.set_nonblocking(true)?;
    let (out, from) = channel(UnixStream::from_std(core_main)?);
    let (halt_out, halt_from) = channel(UnixStream::from_std(core_halt)?);
    let mut core = Core {
        out,
        from,
        halt_out,
        halt_from,
    };
    let hello = Hello {
        contract: CONTRACT.to_owned(),
        role: Role::Connection.into(),
        ..Hello::default()
    };
    let welcome = async {
        core.hear().await?;
        core.say(core_to_plugin::Message::Welcome(Welcome {
            run_id: "run".to_owned(),
            now_ns: 1000,
            ping_every_ms: 2000,
            lost_after_ms,
            features: Vec::new(),
        }))
        .await
    };
    let (welcome, session) = tokio::join!(
        welcome,
        Session::open(main, halt, hello, Package::common()?)
    );
    welcome?;
    Ok((core, session?))
}

async fn register(core: &mut Core, session: &mut Session) -> Result<(), Box<dyn Error>> {
    let unit = RegisterUnit {
        unit: "desk".to_owned(),
        devices: vec![DeviceOffer {
            name: "desk.command".to_owned(),
            kind: session.kind("adam.garam.sh/command/v1alpha1"),
            ..DeviceOffer::default()
        }],
        ..RegisterUnit::default()
    };
    session.register(unit).await?;
    core.hear().await?;
    core.say(core_to_plugin::Message::UnitRegistered(UnitRegistered {
        unit: "desk".to_owned(),
        device_numbers: vec![7],
        epoch: 1,
    }))
    .await?;
    session.next().await?;
    Ok(())
}

fn act(key: &str, epoch: u64) -> core_to_plugin::Message {
    let start = Start {
        script: "true".to_owned(),
        ..Start::default()
    };
    let content = ActionContent {
        device: "desk.command".to_owned(),
        r#type: "start".to_owned(),
        arguments: start.encode_to_vec().into(),
        observation: 0,
    };
    core_to_plugin::Message::Act(Act {
        content: content.encode_to_vec().into(),
        envelope: Some(Envelope {
            run_id: "run".to_owned(),
            device_number: 7,
            epoch,
            expires_ns: i64::MAX,
            repeat_key: key.to_owned(),
            sending: 1,
        }),
    })
}

#[tokio::test]
async fn a_halt_overtakes_what_was_sent_before_it() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    register(&mut core, &mut session).await?;
    for number in 0..100 {
        core.say(act(&format!("k-{number}"), 1)).await?;
    }
    core.halt(2).await?;
    core.say(act("after", 2)).await?;

    assert!(matches!(session.next().await?, Event::Halt { epoch: 2 }));
    session.halt_done(2).await?;
    let done = core.halt_from.receive().await?.ok_or("ended")?;
    assert!(matches!(
        done.message,
        Some(halt_to_core::Message::HaltDone(done)) if done.epoch == 2
    ));

    let Event::Act(action) = session.next().await? else {
        return Err("not an action".into());
    };
    assert_eq!(action.repeat_key, "after");
    for number in 0..100 {
        let plugin_to_core::Message::ActionReport(report) = core.hear().await? else {
            return Err("not a report".into());
        };
        assert_eq!(report.repeat_key, format!("k-{number}"));
        assert!(matches!(
            report.report,
            Some(Report::Ended(end)) if end.reason() == EndReason::Halt
        ));
    }
    Ok(())
}

#[tokio::test]
async fn a_ping_is_answered_and_sets_the_clock() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    let now_ns = 5_000_000_000_000;
    core.say(core_to_plugin::Message::Ping(Ping { number: 3, now_ns }))
        .await?;
    core.halt(2).await?;
    // The halt comes first, so the ping is answered only in the second call.
    assert!(matches!(session.next().await?, Event::Halt { .. }));
    let next = tokio::time::timeout(Duration::from_millis(50), session.next());
    assert!(next.await.is_err());
    assert!(matches!(
        core.hear().await?,
        plugin_to_core::Message::Pong(pong) if pong.number == 3
    ));
    assert!(session.clock().now_ns() >= now_ns);
    Ok(())
}

#[tokio::test]
async fn a_core_that_is_silent_or_gone_is_lost() -> Result<(), Box<dyn Error>> {
    let (_core, mut session) = open(50).await?;
    assert!(matches!(session.next().await, Err(SessionError::CoreLost)));
    let (core, mut session) = open(8000).await?;
    drop(core);
    assert!(matches!(session.next().await, Err(SessionError::CoreLost)));
    Ok(())
}

#[tokio::test]
async fn open_files_arrive_with_their_message_and_in_its_order() -> Result<(), Box<dyn Error>> {
    let (one, two) = UnixStream::pair()?;
    let (main, our_main) = StdUnixStream::pair()?;
    let (halt, our_halt) = StdUnixStream::pair()?;
    let list = |id| CoreToLauncher {
        id,
        request: Some(core_to_launcher::Request::List(List {})),
    };
    descriptors::send(&one, &list(1), &[]).await?;
    descriptors::send(&one, &list(2), &[main.as_fd(), halt.as_fd()]).await?;
    drop((one, main, halt));

    let mut reader = descriptors::Reader::default();
    let mut ids = Vec::new();
    while let Some(message) = reader.receive::<CoreToLauncher>(&two).await? {
        ids.push(message.id);
    }
    assert_eq!(ids, vec![1, 2]);
    for word in ["main", "halt"] {
        let mut file = StdUnixStream::from(reader.take_file().ok_or("a file is missing")?);
        file.write_all(word.as_bytes())?;
    }
    for (mut ours, word) in [(our_main, "main"), (our_halt, "halt")] {
        let mut got = String::new();
        ours.read_to_string(&mut got)?;
        assert_eq!(got, word);
    }
    assert!(reader.take_file().is_none());
    Ok(())
}
