//! The example part, not changed, against a core that speaks the Link contract, played by hand over
//! its two sockets.

#[path = "shared/ends.rs"]
mod ends;
mod link_core;
#[path = "example/part.rs"]
mod part;

use std::error::Error;
use std::time::Duration;

use adam_contract::command::v1beta1::Start;
use adam_link as wire;
use adam_link::word::Word as W;
use adam_sdk::connection::{Connection, Event, Program, Unsure};
use adam_sdk::device::{Guard, Kind, Limits, Offer, Unit};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::kinds::command;
use adam_sdk::kinds::files;
use adam_sdk::link::Link;
use link_core::{Core, Failed, Socket, link};
use prost::Message;
use tokio::sync::mpsc;
use tokio::time::timeout;

trait Reports {
    async fn report(&mut self) -> Result<wire::report::What, Failed>;
}

impl Reports for Socket {
    async fn report(&mut self) -> Result<wire::report::What, Failed> {
        match self.hear().await? {
            W::Report(report) => Ok(report.what.ok_or("an empty report")?),
            other => Err(format!("not a report: {other:?}").into()),
        }
    }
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
            room: 1 << 20,
            can: vec![wire::Addition::Flow.into()],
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

#[tokio::test]
async fn a_guard_and_a_device_that_did_not_confirm_are_said() -> Result<(), Failed> {
    let (end, mut core) = link()?;
    let part = tokio::spawn(async move {
        let program = Program {
            name: "arm".to_owned(),
            version: "0".to_owned(),
        };
        let kind = Kind::common(command::KIND).map_err(|error| error.to_string())?;
        let mut connection = Connection::open(end, program, vec![kind]).await?;
        connection
            .register(Unit {
                devices: vec![Offer {
                    number: 1,
                    name: "shell".to_owned(),
                    kind: command::KIND.to_owned(),
                    limits: Limits {
                        dead_within_ms: 20,
                        guard: Some(Guard::ChipWatchdog),
                        ..Limits::default()
                    },
                    ..Offer::default()
                }],
                ..Unit::default()
            })
            .await?;
        loop {
            if let Event::Halt { epoch } = connection.next().await? {
                connection
                    .stopped_unsure_of(epoch, Unsure::default(), &[1])
                    .await?;
            }
        }
        #[expect(unreachable_code, reason = "it names the error of the loop")]
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    });

    let W::Hello(_) = core.sure.hear().await? else {
        return Err("no hello".into());
    };
    core.sure
        .say(W::Hello(wire::Hello {
            versions: vec![1],
            max_word: 1 << 20,
            lost_after_ms: 60_000,
            ..wire::Hello::default()
        }))
        .await?;
    let W::Register(register) = core.sure.hear().await? else {
        return Err("no unit".into());
    };
    let limits = register.devices.first().and_then(|d| d.limits.as_ref());
    let limits = limits.ok_or("no limits")?;
    assert_eq!(
        (limits.dead_within_ms, limits.guard()),
        (20, wire::Guard::ChipWatchdog)
    );
    core.urgent
        .say(W::Stop(wire::Stop {
            what: None,
            epoch: 2,
        }))
        .await?;
    let W::Stopped(stopped) = core.urgent.hear().await? else {
        return Err("no stopped".into());
    };
    assert_eq!(stopped.unsure_devices, [1]);
    part.abort();
    Ok(())
}

/// A part that prints `printed` bytes for each action and ends it when told to by `ends`: at once,
/// or only when it hears of a registration after the first.
async fn printer(
    end: Link,
    printed: usize,
    ends: Ends,
    heard: mpsc::UnboundedSender<Vec<u32>>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let program = Program {
        name: "printer".to_owned(),
        version: "0".to_owned(),
    };
    let gives = vec![Kind::common(command::KIND)?];
    let mut connection = Connection::open(end, program, gives).await?;
    let reporter = connection.reporter();
    let shell = Offer {
        number: 1,
        name: "shell".to_owned(),
        kind: command::KIND.to_owned(),
        ..Offer::default()
    };
    connection
        .register(Unit {
            name: "desk".to_owned(),
            devices: vec![shell],
            ..Unit::default()
        })
        .await?;
    let mut held = Vec::new();
    let mut registered = 0;
    loop {
        match connection.next().await? {
            Event::Act(action) => {
                reporter
                    .running(&action.sending, Default::default())
                    .await?;
                let output = vec![b'a'; printed];
                command::write_output(&reporter, &action.sending, 0, &output).await?;
                if ends == Ends::AtOnce {
                    let end = End::done(Vec::new());
                    reporter.ended(&action.sending, end).await?;
                } else {
                    held.push(action.sending);
                }
            }
            Event::Registered { .. } => {
                registered += 1;
                if registered > 1 {
                    for sending in held.drain(..) {
                        let end = End::done(Vec::new());
                        reporter.ended(&sending, end).await?;
                    }
                }
            }
            Event::Halt { epoch } => connection.stopped(epoch, Unsure::default()).await?,
            Event::Lost { devices } => heard.send(devices)?,
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ends {
    AtOnce,
    AfterAReturn,
}

fn hello(now_us: u64, max_word: u32, room: u32) -> W {
    W::Hello(wire::Hello {
        versions: vec![1],
        max_word,
        lost_after_ms: 60_000,
        now_us,
        room,
        can: vec![wire::Addition::Flow.into()],
        ..wire::Hello::default()
    })
}

fn registered(mark: u64) -> W {
    W::Registered(wire::Registered {
        unit: 1,
        mark,
        epoch: 1,
        taken: true,
        ..wire::Registered::default()
    })
}

fn halt(epoch: u32) -> W {
    W::Stop(wire::Stop { what: None, epoch })
}

/// Hears the `Hello` of a part, answers it and hears its unit.
async fn welcome(core: &mut Core, answer: W) -> Result<(), Failed> {
    let W::Hello(_) = core.sure.hear().await? else {
        return Err("no hello".into());
    };
    core.sure.say(answer).await?;
    let W::Register(_) = core.sure.hear().await? else {
        return Err("no unit".into());
    };
    Ok(())
}

async fn piece(core: &mut Core) -> Result<(u64, usize), Failed> {
    match core.sure.hear().await? {
        W::Piece(piece) => Ok((piece.position, piece.data.len())),
        other => Err(format!("not a piece: {other:?}").into()),
    }
}

async fn never_started(core: &mut Core) -> Result<wire::Why, Failed> {
    match core.sure.report().await? {
        wire::report::What::NotStarted(nothing) => Ok(nothing.why()),
        other => Err(format!("it started: {other:?}").into()),
    }
}

async fn state(core: &mut Core) -> Result<wire::DeviceState, Failed> {
    match core.sure.hear().await? {
        W::Register(register) => Ok(register.devices.first().ok_or("no device")?.state()),
        other => Err(format!("not a state: {other:?}").into()),
    }
}

#[tokio::test]
async fn pieces_wait_for_room_and_a_halt_is_heard_meanwhile() -> Result<(), Failed> {
    use wire::report::What;

    let (end, mut core) = link()?;
    let (heard, _lost) = mpsc::unbounded_channel();
    let _part = tokio::spawn(printer(end, 300, Ends::AtOnce, heard));
    welcome(&mut core, hello(0, 256, 200)).await?;
    core.sure.say(registered(42)).await?;
    core.sure.say(act(1, "")).await?;
    assert!(matches!(core.sure.report().await?, What::Running(_)));
    assert_eq!(piece(&mut core).await?, (0, 84));
    assert_eq!(piece(&mut core).await?, (84, 84));

    core.urgent.say(halt(2)).await?;
    assert!(matches!(core.urgent.hear().await?, W::Stopped(_)));

    core.sure
        .say(W::Reached(wire::Reached {
            key: key(1),
            retry: 1,
            position: 168,
        }))
        .await?;
    assert_eq!(piece(&mut core).await?, (168, 84));
    assert_eq!(piece(&mut core).await?, (252, 48));
    // Behind all that was printed.
    assert!(matches!(core.sure.report().await?, What::Ended(_)));
    Ok(())
}

#[tokio::test]
async fn a_core_that_takes_no_more_does_not_keep_a_halt_back() -> Result<(), Failed> {
    let (end, mut core) = link()?;
    let (heard, _lost) = mpsc::unbounded_channel();
    // More than a socket holds, which the core does not read.
    let _part = tokio::spawn(printer(end, 3 << 20, Ends::AtOnce, heard));
    welcome(&mut core, hello(0, 1 << 20, 8 << 20)).await?;
    core.sure.say(registered(42)).await?;
    core.sure.say(act(1, "")).await?;
    let running = core.sure.report().await?;
    assert!(matches!(running, wire::report::What::Running(_)));
    core.urgent.say(halt(2)).await?;
    assert!(matches!(core.urgent.hear().await?, W::Stopped(_)));
    Ok(())
}

#[tokio::test]
async fn what_is_read_late_does_not_undo_what_was_heard() -> Result<(), Failed> {
    let (end, mut core) = link()?;
    let (heard, _lost) = mpsc::unbounded_channel();
    let _part = tokio::spawn(printer(end, 0, Ends::AtOnce, heard));
    welcome(&mut core, hello(1_000_000, 1 << 20, 1 << 20)).await?;
    // The halt overtakes the answer of the unit, which holds the epoch from before it.
    core.urgent.say(halt(2)).await?;
    assert!(matches!(core.urgent.hear().await?, W::Stopped(_)));
    core.sure.say(registered(42)).await?;
    core.sure.say(act(1, "")).await?;
    assert_eq!(never_started(&mut core).await?, wire::Why::OldEpoch);

    // A time from before: the clock does not go back.
    core.sure.say(W::Alive(wire::Alive { now_us: 5 })).await?;
    let mut late = act(2, "");
    if let W::Act(act) = &mut late {
        (act.epoch, act.start_before_us) = (2, 500_000);
    }
    core.sure.say(late).await?;
    assert_eq!(never_started(&mut core).await?, wire::Why::Late);

    // A stop of the next sending, ahead of it.
    core.urgent
        .say(W::Stop(wire::Stop {
            what: Some(wire::stop::What::One(wire::StopOne {
                key: key(2),
                retry: 2,
            })),
            epoch: 0,
        }))
        .await?;
    let mut again = act(2, "");
    if let W::Act(act) = &mut again {
        (act.epoch, act.retry) = (2, 2);
    }
    core.sure.say(again).await?;
    assert_eq!(never_started(&mut core).await?, wire::Why::StoppedBefore);
    Ok(())
}

#[tokio::test]
async fn the_first_sending_is_number_one_and_answered_as_the_link_counts_it() -> Result<(), Failed>
{
    let (end, mut core) = link()?;
    let part = tokio::spawn(async move {
        let program = Program {
            name: "shell".to_owned(),
            version: "0".to_owned(),
        };
        let gives = vec![Kind::common(command::KIND)?];
        let mut connection = Connection::open(end, program, gives).await?;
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
        connection.register(unit).await?;
        loop {
            if let Event::Act(action) = connection.next().await? {
                let number = action.sending.number();
                let reporter = connection.reporter();
                reporter
                    .running(&action.sending, Default::default())
                    .await?;
                return Ok::<_, Box<dyn Error + Send + Sync>>(number);
            }
        }
    });
    welcome(&mut core, hello(0, 1 << 20, 1 << 20)).await?;
    core.sure.say(registered(42)).await?;
    let mut first = act(1, "");
    if let W::Act(act) = &mut first {
        act.retry = 0;
    }
    core.sure.say(first).await?;

    let W::Report(report) = core.sure.hear().await? else {
        return Err("no report".into());
    };
    assert_eq!(report.retry, 0);
    assert_eq!(part.await?.map_err(|why| why.to_string())?, 1);
    Ok(())
}

#[tokio::test]
async fn a_device_is_not_ready_while_it_runs_what_another_memory_held() -> Result<(), Failed> {
    let (end, mut core) = link()?;
    let (heard, mut lost) = mpsc::unbounded_channel();
    let _part = tokio::spawn(printer(end, 0, Ends::AfterAReturn, heard));
    welcome(&mut core, hello(0, 1 << 20, 1 << 20)).await?;
    core.sure.say(registered(42)).await?;
    core.sure.say(act(1, "")).await?;
    let running = core.sure.report().await?;
    assert!(matches!(running, wire::report::What::Running(_)));

    core.sure.say(W::Hello(wire::Hello::default())).await?;
    welcome(&mut core, hello(0, 1 << 20, 1 << 20)).await?;
    assert_eq!(lost.recv().await, Some(vec![1]));
    core.sure.say(registered(43)).await?;
    assert_eq!(state(&mut core).await?, wire::DeviceState::Away);
    // The part ends it now, and says nothing of it: the core does not know it.
    assert_eq!(state(&mut core).await?, wire::DeviceState::Ready);
    Ok(())
}

#[tokio::test]
async fn a_stop_after_a_loss_still_reaches_what_goes_on() -> Result<(), Failed> {
    let (end, mut core) = link()?;
    let (heard, mut stops) = mpsc::unbounded_channel();
    let _part = tokio::spawn(async move {
        let program = Program {
            name: "lasting".to_owned(),
            version: "0".to_owned(),
        };
        let gives = vec![Kind::common(command::KIND).map_err(|error| error.to_string())?];
        let mut connection = Connection::open(end, program, gives).await?;
        let reporter = connection.reporter();
        let shell = Offer {
            number: 1,
            name: "shell".to_owned(),
            kind: command::KIND.to_owned(),
            ..Offer::default()
        };
        connection
            .register(Unit {
                name: "desk".to_owned(),
                devices: vec![shell],
                ..Unit::default()
            })
            .await?;
        loop {
            match connection.next().await? {
                Event::Act(action) => {
                    reporter
                        .running(&action.sending, Default::default())
                        .await?;
                }
                // What it runs goes on over a loss, so it ends nothing here.
                Event::Stop { why, .. } => heard.send(why)?,
                _ => {}
            }
        }
        #[expect(unreachable_code, reason = "it names the error of the loop")]
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    });
    welcome(&mut core, hello(0, 1 << 20, 1 << 20)).await?;
    core.sure.say(registered(42)).await?;
    core.sure.say(act(1, "wait")).await?;
    let running = core.sure.report().await?;
    assert!(matches!(running, wire::report::What::Running(_)));

    core.sure.say(W::Hello(wire::Hello::default())).await?;
    welcome(&mut core, hello(0, 1 << 20, 1 << 20)).await?;
    core.sure.say(registered(42)).await?;
    assert_eq!(stops.recv().await, Some(Why::SenderGone));
    core.urgent
        .say(W::Stop(wire::Stop {
            what: Some(wire::stop::What::One(wire::StopOne {
                key: key(1),
                retry: 1,
            })),
            epoch: 0,
        }))
        .await?;
    let stop = timeout(Duration::from_secs(5), stops.recv()).await?;
    assert_eq!(stop, Some(Why::Stopped));
    Ok(())
}

#[tokio::test]
async fn a_read_that_a_lost_session_cut_short_is_not_said_done() -> Result<(), Failed> {
    let (end, mut core) = link()?;
    let (done, mut ended) = mpsc::unbounded_channel();
    let _part = tokio::spawn(async move {
        let program = Program {
            name: "reader".to_owned(),
            version: "0".to_owned(),
        };
        let gives = vec![Kind::common(files::KIND).map_err(|error| error.to_string())?];
        let mut connection = Connection::open(end, program, gives).await?;
        let reporter = connection.reporter();
        let disk = Offer {
            number: 1,
            name: "disk".to_owned(),
            kind: files::KIND.to_owned(),
            ..Offer::default()
        };
        connection
            .register(Unit {
                name: "desk".to_owned(),
                devices: vec![disk],
                ..Unit::default()
            })
            .await?;
        loop {
            if let Event::Act(action) = connection.next().await? {
                let content = vec![b'a'; 4096].into();
                reporter.bytes(&action.sending, 0, content).await?;
                reporter
                    .ended(&action.sending, End::done(Vec::new()))
                    .await?;
                done.send(())?;
            }
        }
        #[expect(unreachable_code, reason = "it names the error of the loop")]
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    });
    // Room for less than the file, so that some of it waits.
    welcome(&mut core, hello(0, 1 << 20, 1024)).await?;
    core.sure.say(registered(42)).await?;
    core.sure
        .say(W::Act(wire::Act {
            device: 1,
            r#type: 1,
            key: key(1),
            retry: 1,
            epoch: 1,
            ..wire::Act::default()
        }))
        .await?;
    timeout(Duration::from_secs(5), ended.recv()).await?;

    core.sure.say(W::Hello(wire::Hello::default())).await?;
    // The pieces that there was room for were on their way before.
    while let W::Piece(_) = core.sure.hear().await? {}
    core.sure.say(hello(0, 1 << 20, 1024)).await?;
    let W::Register(_) = core.sure.hear().await? else {
        return Err("no unit".into());
    };
    core.sure.say(registered(42)).await?;
    core.sure
        .say(W::Ask(wire::Ask {
            key: key(1),
            retry: 1,
            device: 1,
            ..wire::Ask::default()
        }))
        .await?;
    let wire::report::What::Ended(end) = core.sure.report().await? else {
        return Err("not an end".into());
    };
    assert_eq!(
        (end.outcome(), end.why()),
        (wire::Outcome::Stopped, wire::Why::SenderGone)
    );
    Ok(())
}

#[tokio::test]
async fn a_read_that_ends_before_its_unit_is_taken_again_is_not_said_done() -> Result<(), Failed> {
    let (end, mut core) = link()?;
    let (began, mut acted) = mpsc::unbounded_channel();
    let _part = tokio::spawn(async move {
        let program = Program {
            name: "reader".to_owned(),
            version: "0".to_owned(),
        };
        let gives = vec![Kind::common(files::KIND).map_err(|error| error.to_string())?];
        let mut connection = Connection::open(end, program, gives).await?;
        let disk = Offer {
            number: 1,
            name: "disk".to_owned(),
            kind: files::KIND.to_owned(),
            ..Offer::default()
        };
        connection
            .register(Unit {
                name: "desk".to_owned(),
                devices: vec![disk],
                ..Unit::default()
            })
            .await?;
        loop {
            if let Event::Act(action) = connection.next().await? {
                began.send((connection.reporter(), action.sending))?;
            }
        }
        #[expect(unreachable_code, reason = "it names the error of the loop")]
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    });
    welcome(&mut core, hello(0, 1 << 20, 1 << 20)).await?;
    core.sure.say(registered(42)).await?;
    core.sure
        .say(W::Act(wire::Act {
            device: 1,
            r#type: 1,
            key: key(1),
            retry: 1,
            epoch: 1,
            ..wire::Act::default()
        }))
        .await?;
    let (reporter, sending) = timeout(Duration::from_secs(5), acted.recv())
        .await?
        .ok_or("no action")?;

    core.sure.say(W::Hello(wire::Hello::default())).await?;
    let W::Hello(_) = core.sure.hear().await? else {
        return Err("no hello".into());
    };
    core.sure.say(hello(0, 1 << 20, 1 << 20)).await?;
    let W::Register(_) = core.sure.hear().await? else {
        return Err("no unit".into());
    };
    // The session is there, and has not taken the unit yet.
    let content = vec![b'a'; 4096].into();
    reporter.bytes(&sending, 0, content).await?;
    reporter.ended(&sending, End::done(Vec::new())).await?;
    core.sure.say(registered(42)).await?;
    core.sure
        .say(W::Ask(wire::Ask {
            key: key(1),
            retry: 1,
            device: 1,
            ..wire::Ask::default()
        }))
        .await?;
    let wire::report::What::Ended(end) = core.sure.report().await? else {
        return Err("not an end".into());
    };
    assert_eq!(
        (end.outcome(), end.why()),
        (wire::Outcome::Stopped, wire::Why::SenderGone)
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_to_a_hello_said_again_is_not_a_new_core() -> Result<(), Failed> {
    let (end, mut core) = link()?;
    let (heard, _lost) = mpsc::unbounded_channel();
    let _part = tokio::spawn(printer(end, 1, Ends::AtOnce, heard));
    // The first answer comes only after the part has said it a second time.
    let W::Hello(_) = core.sure.hear().await? else {
        return Err("no hello".into());
    };
    let W::Hello(_) = core.sure.hear().await? else {
        return Err("no hello again".into());
    };
    core.sure.say(hello(0, 1 << 20, 1 << 20)).await?;
    core.sure.say(hello(0, 1 << 20, 1 << 20)).await?;
    let W::Register(_) = core.sure.hear().await? else {
        return Err("no unit".into());
    };
    core.sure.say(registered(42)).await?;
    // Had it taken the second answer for a new core, it would say Hello and not run this.
    core.sure.say(act(1, "print")).await?;
    let running = core.sure.report().await?;
    assert!(matches!(running, wire::report::What::Running(_)));
    Ok(())
}

/// What a part says of one action: its end, or that it did not start.
#[derive(Clone, Copy)]
enum Said {
    Ended(Outcome, Why),
    NotStarted(Why),
}

#[tokio::test]
async fn every_outcome_and_reason_of_an_end_is_said_in_its_own_form() -> Result<(), Failed> {
    let mut says = Vec::new();
    let mut wanted = Vec::new();
    for (outcome, said) in ends::OUTCOMES {
        for (why, reason) in ends::ENDED {
            says.push(Said::Ended(outcome, why));
            wanted.push((Some(said), reason));
        }
    }
    for (why, reason) in ends::NOT_STARTED {
        says.push(Said::NotStarted(why));
        wanted.push((None, reason));
    }

    let (end, mut core) = link()?;
    tokio::spawn(async move {
        let program = Program {
            name: "disk".to_owned(),
            version: "0".to_owned(),
        };
        let gives = vec![Kind::common(files::KIND).map_err(|error| error.to_string())?];
        let mut connection = Connection::open(end, program, gives).await?;
        let reporter = connection.reporter();
        let disk = Offer {
            number: 1,
            name: "disk".to_owned(),
            kind: files::KIND.to_owned(),
            ..Offer::default()
        };
        connection
            .register(Unit {
                name: "desk".to_owned(),
                devices: vec![disk],
                ..Unit::default()
            })
            .await?;
        let mut says = says.into_iter();
        loop {
            if let Event::Act(action) = connection.next().await? {
                match says.next() {
                    Some(Said::Ended(outcome, why)) => {
                        let end = End::new(outcome, why, "");
                        reporter.ended(&action.sending, end).await?;
                    }
                    Some(Said::NotStarted(why)) => {
                        reporter
                            .not_started(&action.sending, why, String::new())
                            .await?;
                    }
                    None => return Err("more actions than there are ends".into()),
                }
            }
        }
        #[expect(unreachable_code, reason = "it names the error of the loop")]
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    });
    welcome(&mut core, hello(0, 1 << 20, 1 << 20)).await?;
    core.sure.say(registered(42)).await?;
    for (number, want) in (1..).zip(wanted) {
        core.sure
            .say(W::Act(wire::Act {
                device: 1,
                r#type: 1,
                key: key(number),
                retry: 1,
                epoch: 1,
                ..wire::Act::default()
            }))
            .await?;
        let heard = match timeout(Duration::from_secs(5), core.sure.report()).await?? {
            wire::report::What::Ended(ended) => (Some(ended.outcome()), ended.why()),
            wire::report::What::NotStarted(nothing) => (None, nothing.why()),
            other => return Err(format!("not an end: {other:?}").into()),
        };
        assert_eq!(heard, want, "action {number}");
    }
    Ok(())
}
