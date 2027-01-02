//! A session against a core that the test plays by hand.

use std::error::Error;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use adam_contract::command::v1beta1::Start;
use adam_contract::core::v1beta1::{
    ActionContent, End, EndReason, Outcome, Piece, StreamEvent, UnconfirmedStop,
};
use adam_contract::kind::Package;
use adam_contract::plugin::v1beta1::{
    Act, ActionReport, CancelSending, CoreToPlugin, CutOff, DeviceOffer, Envelope, Halt,
    HaltToCore, HaltToPlugin, Hello, Ping, PluginToCore, Reached, RegisterUnit, Release, Role,
    StreamPiece, TakePiece, UnitRefused, UnitRegistered, UnitTakenOut, Welcome, WithdrawUnit,
    action_report::Report, core_to_plugin, halt_to_core, halt_to_plugin, plugin_to_core,
};
use adam_contract::pointer::v1alpha1::{Click, Position};
use adam_contract::pool::v1alpha1::Slot;
use adam_contract::pool::v1alpha1::{PoolClosed, PoolOpened};
use adam_sdk_old::channel::{ChannelError, Receiver, Sender, channel};
use adam_sdk_old::frame::{FrameError, MAX_FRAME};
use adam_sdk_old::pool::{Pool, check};
use adam_sdk_old::session::{CONTRACT, Event, Session, SessionError};
use prost::Message;
use tokio::net::UnixStream;

const ARM: &[u8] = include_bytes!("../../../sdk/go/receive/testdata/arm.binpb");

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

    async fn release(
        &mut self,
        epoch: u64,
        device_numbers: Vec<u64>,
    ) -> Result<(), Box<dyn Error>> {
        let message = Some(halt_to_plugin::Message::Release(Release {
            device_numbers,
            epoch,
            handed_over: false,
        }));
        Ok(self.halt_out.send(&HaltToPlugin { message }).await?)
    }

    async fn cut_off(&mut self, key: &str) -> Result<(), Box<dyn Error>> {
        let message = Some(halt_to_plugin::Message::CutOff(CutOff {
            unit: "desk".to_owned(),
            repeat_key: key.to_owned(),
            sending: 1,
        }));
        Ok(self.halt_out.send(&HaltToPlugin { message }).await?)
    }

    async fn registered(&mut self, device_numbers: Vec<u64>) -> Result<(), Box<dyn Error>> {
        self.say(core_to_plugin::Message::UnitRegistered(UnitRegistered {
            unit: "desk".to_owned(),
            device_numbers,
            epoch: 1,
            slot_readers: 1,
        }))
        .await
    }

    async fn ping(&mut self, number: u64, now_ns: i64) -> Result<(), Box<dyn Error>> {
        self.say(core_to_plugin::Message::Ping(Ping { number, now_ns }))
            .await
    }

    /// Lets the session answer what the core said and returns the report on the action.
    async fn answered(&mut self, session: &mut Session) -> Result<Report, Box<dyn Error>> {
        tokio::select! {
            event = session.next() => Err(format!("not an answer: {event:?}").into()),
            message = self.hear() => match message? {
                plugin_to_core::Message::ActionReport(report) => Ok(report.report.ok_or("empty")?),
                other => Err(format!("not a report: {other:?}").into()),
            },
        }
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
    let mut packages = Package::common()?;
    packages.push(Package::parse(ARM)?);
    let (welcome, session) = tokio::join!(welcome, Session::open(main, halt, hello, packages));
    welcome?;
    Ok((core, session?))
}

/// Says that the unit desk has devices of these names.
async fn offer(core: &mut Core, session: &Session, names: &[&str]) -> Result<(), Box<dyn Error>> {
    let device = |name: &&str| DeviceOffer {
        name: (*name).to_owned(),
        kind: session.kind(if name.ends_with(".arm") {
            "acme.example/arm/v1alpha1"
        } else {
            "adam.garam.sh/command/v1beta1"
        }),
        ..DeviceOffer::default()
    };
    let unit = RegisterUnit {
        unit: "desk".to_owned(),
        devices: names.iter().map(device).collect(),
        ..RegisterUnit::default()
    };
    session.register(unit).await?;
    core.hear().await?;
    Ok(())
}

/// Makes desk.command the device 7, with the epoch 1.
async fn register(core: &mut Core, session: &mut Session) -> Result<(), Box<dyn Error>> {
    offer(core, session, &["desk.command"]).await?;
    core.registered(vec![7]).await?;
    session.next().await?;
    Ok(())
}

async fn withdraw(core: &mut Core, session: &Session) -> Result<(), Box<dyn Error>> {
    let unit = WithdrawUnit {
        unit: "desk".to_owned(),
        ..WithdrawUnit::default()
    };
    let message = plugin_to_core::Message::WithdrawUnit(unit);
    session.outbox().send(message).await?;
    core.hear().await?;
    Ok(())
}

fn act(key: &str, epoch: u64) -> core_to_plugin::Message {
    act_on(7, "desk.command", key, epoch)
}

fn act_on(device_number: u64, device: &str, key: &str, epoch: u64) -> core_to_plugin::Message {
    let start = Start {
        script: "true".to_owned(),
        ..Start::default()
    };
    let content = ActionContent {
        device: device.to_owned(),
        r#type: "start".to_owned(),
        arguments: start.encode_to_vec().into(),
        observation: 0,
    };
    core_to_plugin::Message::Act(Act {
        content: content.encode_to_vec().into(),
        envelope: Some(Envelope {
            run_id: "run".to_owned(),
            device_number,
            epoch,
            expires_ns: i64::MAX,
            repeat_key: key.to_owned(),
            sending: 1,
        }),
    })
}

fn report(repeat_key: String) -> plugin_to_core::Message {
    plugin_to_core::Message::ActionReport(ActionReport {
        repeat_key,
        ..ActionReport::default()
    })
}

async fn action(session: &mut Session) -> Result<String, Box<dyn Error>> {
    match session.next().await? {
        Event::Act(action) => Ok(action.repeat_key),
        other => Err(format!("not an action: {other:?}").into()),
    }
}

fn is_gone(report: &Report) -> bool {
    matches!(report, Report::Ended(end) if end.outcome() == Outcome::Gone)
}

#[tokio::test]
async fn an_answer_to_a_halt_names_as_many_stops_as_the_contract_allows()
-> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    for (given, named, more) in [(1, 1, false), (64, 64, false), (65, 64, true)] {
        let unconfirmed = (0..given).map(|number| UnconfirmedStop {
            repeat_key: format!("k-{number}"),
            reason: "it has not ended".to_owned(),
        });
        session.halt_done_except(2, unconfirmed.collect()).await?;
        let said = core.halt_from.receive().await?.ok_or("ended")?;
        let Some(halt_to_core::Message::HaltDone(done)) = said.message else {
            return Err(format!("not a HaltDone: {said:?}").into());
        };
        assert_eq!(
            (done.unconfirmed.len(), done.more_unconfirmed),
            (named, more)
        );
        assert_eq!(done.unconfirmed[0].repeat_key, "k-0");
    }
    Ok(())
}

#[tokio::test]
async fn a_reason_is_cut_to_what_the_contract_allows() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    for (given, said) in [
        ("a".repeat(200), "a".repeat(200)),
        ("a".repeat(201), "a".repeat(200)),
        ("가".repeat(67), "가".repeat(66)),
    ] {
        let unconfirmed = vec![UnconfirmedStop {
            repeat_key: "k".to_owned(),
            reason: given,
        }];
        session.halt_done_except(2, unconfirmed).await?;
        let Some(halt_to_core::Message::HaltDone(done)) =
            core.halt_from.receive().await?.ok_or("ended")?.message
        else {
            return Err("not a HaltDone".into());
        };
        assert_eq!(done.unconfirmed[0].reason, said);
    }
    Ok(())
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
            && done.unconfirmed.is_empty() && !done.more_unconfirmed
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
    core.ping(3, now_ns).await?;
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
async fn a_halt_comes_before_what_was_already_read() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    register(&mut core, &mut session).await?;
    for number in 0..60 {
        core.say(act(&format!("k-{number}"), 1)).await?;
    }
    assert_eq!(action(&mut session).await?, "k-0");
    core.halt(2).await?;
    assert!(matches!(session.next().await?, Event::Halt { epoch: 2 }));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_opening_waits_no_longer_than_it_says() -> Result<(), Box<dyn Error>> {
    let (main, _core_main) = StdUnixStream::pair()?;
    let (halt, _core_halt) = StdUnixStream::pair()?;
    let began = tokio::time::Instant::now();
    let session = Session::open(main, halt, Hello::default(), Vec::new()).await;
    assert!(matches!(session, Err(SessionError::CoreLost)));
    assert_eq!(began.elapsed().as_secs(), 30);
    Ok(())
}

#[tokio::test]
async fn a_core_that_does_not_read_holds_up_no_halt_and_is_lost() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(500).await?;
    let outbox = session.outbox();
    let sent = Arc::new(AtomicU64::new(0));
    let count = Arc::clone(&sent);
    let sender = tokio::spawn(async move {
        loop {
            if let Err(error) = outbox.send(report("a".repeat(64 * 1024))).await {
                return error;
            }
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    // The queue and the socket are full once the sender gets no further.
    let mut before = u64::MAX;
    while before != sent.load(Ordering::SeqCst) {
        before = sent.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(before > 200);

    core.ping(1, 1).await?;
    core.halt(2).await?;
    assert!(matches!(session.next().await?, Event::Halt { epoch: 2 }));
    let end = tokio::time::timeout(Duration::from_secs(3), session.next()).await?;
    assert!(matches!(end, Err(SessionError::CoreLost)));
    let end = tokio::time::timeout(Duration::from_secs(3), sender).await??;
    assert!(matches!(end, SessionError::CoreLost));
    Ok(())
}

#[tokio::test]
async fn a_message_that_is_too_long_is_the_senders_error() -> Result<(), Box<dyn Error>> {
    let (mut core, session) = open(8000).await?;
    let sent = session.outbox().send(report("a".repeat(MAX_FRAME))).await;
    assert!(matches!(
        sent,
        Err(SessionError::Channel(ChannelError::Frame(
            FrameError::TooLong(_)
        )))
    ));
    session.outbox().send(report("k".to_owned())).await?;
    assert_eq!(core.hear().await?, report("k".to_owned()));
    Ok(())
}

#[tokio::test]
async fn a_close_sends_what_waits() -> Result<(), Box<dyn Error>> {
    let (mut core, session) = open(8000).await?;
    let outbox = session.outbox();
    for _ in 0..100 {
        outbox.send(report("k".to_owned())).await?;
    }
    session.close().await;
    for _ in 0..100 {
        assert_eq!(core.hear().await?, report("k".to_owned()));
    }
    let late = outbox.send(report("late".to_owned())).await;
    assert!(matches!(late, Err(SessionError::CoreLost)));
    Ok(())
}

#[tokio::test]
async fn the_past_does_not_set_the_clock() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    tokio::time::sleep(Duration::from_millis(30)).await;
    core.ping(1, 2000).await?;
    let next = tokio::time::timeout(Duration::from_millis(30), session.next());
    assert!(next.await.is_err());
    assert!(matches!(
        core.hear().await?,
        plugin_to_core::Message::Pong(pong) if pong.number == 1
    ));
    assert!(session.clock().now_ns() > 50_000_000);
    Ok(())
}

#[tokio::test]
async fn a_ping_keeps_the_core_from_being_lost() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(500).await?;
    let began = tokio::time::Instant::now();
    let pings = async {
        for number in 0..8 {
            core.ping(number, 0).await?;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Kept open, so that the silence is what ends the session.
        std::future::pending::<Result<(), Box<dyn Error>>>().await
    };
    tokio::select! {
        done = pings => done?,
        event = session.next() => assert!(matches!(event, Err(SessionError::CoreLost))),
    }
    assert!(began.elapsed() > Duration::from_millis(800));
    Ok(())
}

#[tokio::test]
async fn a_release_ends_what_has_not_started() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    register(&mut core, &mut session).await?;
    core.release(2, vec![7]).await?;
    assert!(matches!(
        session.next().await?,
        Event::Release { epoch: 2, .. }
    ));
    core.say(act("old", 1)).await?;
    let report = core.answered(&mut session).await?;
    assert!(matches!(report, Report::NotStarted(_)));
    core.say(act("new", 2)).await?;
    assert_eq!(action(&mut session).await?, "new");
    Ok(())
}

#[tokio::test]
async fn a_release_may_overtake_the_registration() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    offer(&mut core, &session, &["desk.command"]).await?;
    core.registered(vec![7]).await?;
    core.release(2, vec![7]).await?;
    assert!(matches!(session.next().await?, Event::Release { .. }));
    assert!(matches!(session.next().await?, Event::Message(_)));
    core.say(act("old", 1)).await?;
    let report = core.answered(&mut session).await?;
    assert!(matches!(report, Report::NotStarted(_)));
    core.say(act("new", 2)).await?;
    assert_eq!(action(&mut session).await?, "new");
    Ok(())
}

#[tokio::test]
async fn numbers_die_with_the_registration() -> Result<(), Box<dyn Error>> {
    for end in ["taken out", "registered again", "withdrawn"] {
        let (mut core, mut session) = open(8000).await?;
        register(&mut core, &mut session).await?;
        core.say(act("before", 1)).await?;
        assert_eq!(action(&mut session).await?, "before");
        match end {
            "taken out" => {
                let unit = "desk".to_owned();
                let message = core_to_plugin::Message::UnitTakenOut(UnitTakenOut { unit });
                core.say(message).await?;
                session.next().await?;
            }
            "registered again" => {
                offer(&mut core, &session, &["desk.command"]).await?;
                core.registered(vec![8]).await?;
                session.next().await?;
                core.say(act_on(8, "desk.command", "new", 1)).await?;
                assert_eq!(action(&mut session).await?, "new");
            }
            _ => withdraw(&mut core, &session).await?,
        }
        core.say(act("after", 1)).await?;
        assert!(is_gone(&core.answered(&mut session).await?), "{end}");
    }
    Ok(())
}

#[tokio::test]
async fn answers_belong_to_the_registrations_in_their_order() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    let names = ["desk.command", "desk.other", "desk.third"];
    offer(&mut core, &session, &names[..1]).await?;
    offer(&mut core, &session, &names).await?;
    offer(&mut core, &session, &names[..2]).await?;
    core.registered(vec![7]).await?;
    session.next().await?;
    core.say(core_to_plugin::Message::UnitRefused(UnitRefused {
        unit: "desk".to_owned(),
        ..UnitRefused::default()
    }))
    .await?;
    session.next().await?;
    core.registered(vec![8, 9]).await?;
    session.next().await?;
    core.say(act_on(9, "desk.other", "k", 1)).await?;
    assert_eq!(action(&mut session).await?, "k");
    Ok(())
}

#[tokio::test]
async fn a_registration_withdrawn_before_its_answer_has_no_numbers() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    offer(&mut core, &session, &["desk.command"]).await?;
    withdraw(&mut core, &session).await?;
    core.registered(vec![7]).await?;
    session.next().await?;
    core.say(act("k", 1)).await?;
    assert!(is_gone(&core.answered(&mut session).await?));
    Ok(())
}

#[tokio::test]
async fn a_registration_that_does_not_fit_the_offer_ends_the_session() -> Result<(), Box<dyn Error>>
{
    for (names, numbers) in [
        (vec!["desk.command"], vec![]),
        (vec!["desk.command"], vec![7, 8]),
        (vec![], vec![]),
    ] {
        let (mut core, mut session) = open(8000).await?;
        if !names.is_empty() {
            offer(&mut core, &session, &names).await?;
        }
        core.registered(numbers).await?;
        assert!(matches!(session.next().await, Err(SessionError::Broken(_))));
    }
    Ok(())
}

/// The action that opens an output on the device 7 in the epoch 1.
fn follow_of(key: &str) -> core_to_plugin::Message {
    let content = ActionContent {
        device: "desk.arm".to_owned(),
        r#type: "follow".to_owned(),
        // The step is 20.
        arguments: vec![0x08, 20].into(),
        observation: 0,
    };
    core_to_plugin::Message::Act(Act {
        content: content.encode_to_vec().into(),
        envelope: Some(Envelope {
            run_id: "run".to_owned(),
            device_number: 7,
            epoch: 1,
            expires_ns: i64::MAX,
            repeat_key: key.to_owned(),
            sending: 1,
        }),
    })
}

/// Makes desk.arm the device 7, with the epoch 1, and opens an output on it for each of these keys.
async fn follow(
    core: &mut Core,
    session: &mut Session,
    keys: &[&str],
) -> Result<(), Box<dyn Error>> {
    offer(core, session, &["desk.arm"]).await?;
    core.registered(vec![7]).await?;
    session.next().await?;
    for key in keys {
        core.say(follow_of(key)).await?;
        assert_eq!(action(session).await?, *key);
    }
    Ok(())
}

fn piece(key: &str, position: u64, last: bool) -> core_to_plugin::Message {
    core_to_plugin::Message::TakePiece(TakePiece {
        repeat_key: key.to_owned(),
        sending: 1,
        piece: Some(Piece {
            position,
            next_position: position + 1,
            // One target, 0.
            data: vec![0x0a, 1, 0].into(),
            last,
        }),
    })
}

fn cancel(key: &str) -> core_to_plugin::Message {
    core_to_plugin::Message::CancelSending(CancelSending {
        unit: "desk".to_owned(),
        repeat_key: key.to_owned(),
        sending: 1,
        halt: false,
    })
}

#[tokio::test]
async fn a_cut_overtakes_the_pieces_sent_before_it() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    follow(&mut core, &mut session, &["k", "l"]).await?;
    for position in 0..20 {
        core.say(piece("k", position, false)).await?;
    }
    assert!(matches!(session.next().await?, Event::Piece(piece) if piece.position == 0));
    core.cut_off("k").await?;
    // Of an output that is not open here there is nothing to cut.
    core.cut_off("no-such-key").await?;
    core.say(cancel("k")).await?;
    core.say(piece("l", 0, false)).await?;
    let Event::Cut(cut) = session.next().await? else {
        return Err("not a cut".into());
    };
    assert_eq!((cut.repeat_key.as_str(), cut.sending), ("k", 1));
    assert_eq!(cut.end.reason(), EndReason::Cancel);
    // The other 19 are gone. The cancel is passed on as that of any action, and `l` flows on.
    assert!(matches!(
        session.next().await?,
        Event::Message(core_to_plugin::Message::CancelSending(_))
    ));
    assert!(matches!(session.next().await?, Event::Piece(piece) if piece.repeat_key == "l"));
    Ok(())
}

#[tokio::test]
async fn an_output_that_is_cut_off_before_it_is_read_does_not_start() -> Result<(), Box<dyn Error>>
{
    let (mut core, mut session) = open(8000).await?;
    follow(&mut core, &mut session, &[]).await?;
    core.say(follow_of("k")).await?;
    for position in 0..5 {
        core.say(piece("k", position, false)).await?;
    }
    core.cut_off("k").await?;
    core.say(cancel("k")).await?;
    core.say(follow_of("l")).await?;
    core.say(piece("l", 0, false)).await?;
    // The cancel is passed on as that of any action, and `l` flows.
    assert!(matches!(
        session.next().await?,
        Event::Message(core_to_plugin::Message::CancelSending(_))
    ));
    assert_eq!(action(&mut session).await?, "l");
    assert!(matches!(session.next().await?, Event::Piece(piece) if piece.repeat_key == "l"));
    let plugin_to_core::Message::ActionReport(report) = core.hear().await? else {
        return Err("not a report".into());
    };
    assert_eq!(report.repeat_key, "k");
    assert!(matches!(
        report.report,
        Some(Report::Ended(end)) if end.reason() == EndReason::Cancel && end.position == Some(0)
    ));
    Ok(())
}

#[tokio::test]
async fn a_halt_cuts_every_output_and_then_comes_itself() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    follow(&mut core, &mut session, &["k", "l"]).await?;
    core.say(piece("l", 0, true)).await?;
    assert!(matches!(session.next().await?, Event::Piece(piece) if piece.last));
    core.halt(2).await?;
    let mut cut = Vec::new();
    for _ in 0..2 {
        let Event::Cut(one) = session.next().await? else {
            return Err("not a cut".into());
        };
        assert_eq!(one.end.reason(), EndReason::Halt);
        cut.push(one.repeat_key);
    }
    cut.sort();
    assert_eq!(cut, ["k", "l"]);
    assert!(matches!(session.next().await?, Event::Halt { epoch: 2 }));
    Ok(())
}

#[tokio::test]
async fn what_the_plugin_says_is_applied_makes_room_for_more() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    follow(&mut core, &mut session, &["k"]).await?;
    // Some more than fit into the bytes that may wait.
    for position in 0..33_000 {
        core.say(piece("k", position, false)).await?;
        assert!(matches!(session.next().await?, Event::Piece(_)));
        if position % 1000 == 0 {
            let reached = plugin_to_core::Message::ActionReport(ActionReport {
                repeat_key: "k".to_owned(),
                sending: 1,
                report: Some(Report::Reached(Reached { position })),
            });
            session.outbox().send(reached).await?;
            core.hear().await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_cancel_alone_ends_the_pieces_too() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    follow(&mut core, &mut session, &["k", "l"]).await?;
    core.say(cancel("k")).await?;
    core.say(piece("k", 0, false)).await?;
    core.say(piece("l", 0, false)).await?;
    assert!(matches!(session.next().await?, Event::Message(_)));
    assert!(matches!(session.next().await?, Event::Piece(piece) if piece.repeat_key == "l"));
    Ok(())
}

#[tokio::test]
async fn a_release_cuts_the_outputs_that_are_not_whole() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    follow(&mut core, &mut session, &["k", "l", "m"]).await?;
    core.say(piece("l", 0, true)).await?;
    assert!(matches!(session.next().await?, Event::Piece(piece) if piece.last));
    core.release(2, vec![7]).await?;
    let mut cut = Vec::new();
    for _ in 0..2 {
        let Event::Cut(one) = session.next().await? else {
            return Err("not a cut".into());
        };
        assert_eq!(one.end.reason(), EndReason::SenderGone);
        cut.push(one.repeat_key);
    }
    cut.sort();
    assert_eq!(cut, ["k", "m"]);
    assert!(matches!(
        session.next().await?,
        Event::Release { epoch: 2, .. }
    ));
    Ok(())
}

#[tokio::test]
async fn an_output_whose_end_was_reported_is_not_cut() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    follow(&mut core, &mut session, &["k", "l"]).await?;
    let ended = plugin_to_core::Message::ActionReport(ActionReport {
        repeat_key: "k".to_owned(),
        sending: 1,
        report: Some(Report::Ended(End::default())),
    });
    session.outbox().send(ended).await?;
    core.hear().await?;
    core.cut_off("k").await?;
    core.cut_off("l").await?;
    assert!(matches!(session.next().await?, Event::Cut(cut) if cut.repeat_key == "l"));
    Ok(())
}

#[tokio::test]
async fn a_piece_that_does_not_pass_ends_its_output() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    follow(&mut core, &mut session, &["k"]).await?;
    core.say(piece("k", 1, false)).await?;
    assert!(matches!(
        session.next().await?,
        Event::Cut(cut) if cut.end.reason() == EndReason::Invalid
    ));
    Ok(())
}

/// Registers a monitor, the device 7, and a pointer that is seen on it, the device 8.
async fn register_a_screen(core: &mut Core, session: &mut Session) -> Result<(), Box<dyn Error>> {
    let device = |name: &str, seen_on: &str| DeviceOffer {
        name: format!("desk.{name}"),
        kind: session.kind(&format!("adam.garam.sh/{name}/v1alpha1")),
        seen_on: seen_on.to_owned(),
        ..DeviceOffer::default()
    };
    let unit = RegisterUnit {
        unit: "desk".to_owned(),
        devices: vec![device("pointer", "desk.monitor"), device("monitor", "")],
        ..RegisterUnit::default()
    };
    session.register(unit).await?;
    core.hear().await?;
    core.registered(vec![8, 7]).await?;
    session.next().await?;
    Ok(())
}

fn picture(sequence: u64, generation: u64, slot: Option<Slot>) -> StreamEvent {
    StreamEvent {
        device_number: 7,
        stream: "picture".to_owned(),
        sequence,
        generation,
        slot,
        ..StreamEvent::default()
    }
}

fn click(key: &str, observation: u64) -> core_to_plugin::Message {
    let at = Some(Position { x: 1, y: 1 });
    let content = ActionContent {
        device: "desk.pointer".to_owned(),
        r#type: "click".to_owned(),
        arguments: Click {
            at,
            ..Click::default()
        }
        .encode_to_vec()
        .into(),
        observation,
    };
    core_to_plugin::Message::Act(Act {
        content: content.encode_to_vec().into(),
        envelope: Some(Envelope {
            run_id: "run".to_owned(),
            device_number: 8,
            epoch: 1,
            expires_ns: i64::MAX,
            repeat_key: key.to_owned(),
            sending: 1,
        }),
    })
}

#[tokio::test]
async fn a_click_holds_only_for_what_was_shown_since_the_last_change() -> Result<(), Box<dyn Error>>
{
    let (mut core, mut session) = open(8000).await?;
    register_a_screen(&mut core, &mut session).await?;
    let out = session.outbox();
    let show = async |event| {
        let piece = StreamPiece { event: Some(event) };
        out.send(plugin_to_core::Message::StreamPiece(piece)).await
    };
    for sequence in 1..=3 {
        show(picture(sequence, 0, None)).await?;
        core.hear().await?;
    }
    for observation in [1, 3] {
        core.say(click("holds", observation)).await?;
        assert_eq!(action(&mut session).await?, "holds");
    }
    let mut refused = async |session: &mut Session, observation| {
        core.say(click("late", observation)).await?;
        let Report::Ended(end) = core.answered(session).await? else {
            return Err("no end".into());
        };
        Ok::<_, Box<dyn Error>>(end.reason())
    };

    out.outdate(7);
    assert_eq!(refused(&mut session, 3).await?, EndReason::Stale);
    // One that it did not show yet.
    assert_eq!(refused(&mut session, 4).await?, EndReason::Invalid);

    out.taken(&[7, 8], true);
    assert_eq!(refused(&mut session, 3).await?, EndReason::Taken);
    out.taken(&[7, 8], false);
    assert_eq!(refused(&mut session, 3).await?, EndReason::Stale);

    show(picture(4, 1, None)).await?;
    core.hear().await?;
    core.say(click("again", 4)).await?;
    assert_eq!(action(&mut session).await?, "again");
    Ok(())
}

#[tokio::test]
async fn a_picture_is_read_where_it_was_written_and_its_slot_goes_back()
-> Result<(), Box<dyn Error>> {
    let (mut of_connection, mut connection) = open(8000).await?;
    register_a_screen(&mut of_connection, &mut connection).await?;
    let mut pool = Pool::new(5, 1, 10_000)?;
    let (offer, file) = pool.offer(7, "picture")?;
    connection.outbox().open_pool(offer, file).await?;
    let slot = pool.write(|bytes| {
        bytes.fill(9);
        bytes.len()
    });
    let plugin_to_core::Message::OpenPool(opened) = of_connection.hear().await? else {
        return Err("no pool".into());
    };
    let file = of_connection.from.claim().ok_or("no memory")?;
    check(file.as_fd(), opened.slots, opened.slot_bytes)?;

    let (mut of_brain, mut brain) = open(8000).await?;
    let to_brain = CoreToPlugin {
        message: Some(core_to_plugin::Message::PoolOpened(PoolOpened {
            pool: 70,
            slots: opened.slots,
            slot_bytes: opened.slot_bytes,
        })),
    };
    // Behind others, so that the file comes in the middle of what is read at once.
    for number in 1..=3 {
        of_brain.ping(number, 1000).await?;
    }
    of_brain.out.send_with(&to_brain, file.as_fd()).await?;
    let slot = Slot {
        pool: 70,
        ..slot.ok_or("no slot")?
    };
    let event = core_to_plugin::Message::StreamEvent(picture(1, 0, Some(slot)));
    of_brain.say(event).await?;

    let Event::Lent(event, lent) = brain.next().await? else {
        return Err("no picture".into());
    };
    assert_eq!(event.sequence, 1);
    assert!(lent.len() == 10_000 && lent.iter().all(|byte| *byte == 9));
    of_brain
        .say(core_to_plugin::Message::PoolClosed(PoolClosed { pool: 70 }))
        .await?;
    let next = tokio::time::timeout(Duration::from_millis(50), brain.next());
    assert!(next.await.is_err());
    assert_eq!(lent[0], 9, "a pool that is closed is read to the end");
    drop(lent);
    for _ in 0..3 {
        assert!(matches!(
            of_brain.hear().await?,
            plugin_to_core::Message::Pong(_)
        ));
    }
    let plugin_to_core::Message::ReturnSlot(returned) = of_brain.hear().await? else {
        return Err("the slot did not come back".into());
    };
    assert_eq!((returned.pool, returned.slot), (70, 0));
    Ok(())
}

#[tokio::test]
async fn a_slot_of_a_pool_that_was_not_opened_breaks_the_contract() -> Result<(), Box<dyn Error>> {
    let (mut core, mut session) = open(8000).await?;
    let event = picture(1, 0, Some(Slot::default()));
    core.say(core_to_plugin::Message::StreamEvent(event))
        .await?;
    let ended = session.next().await;
    assert!(matches!(ended, Err(SessionError::Broken(_))), "{ended:?}");
    Ok(())
}
