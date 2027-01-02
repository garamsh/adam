//! What the part says to a core that the test plays, over the way of the Link contract.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::error::Error;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use adam_link::word::Word as W;
use adam_link::{self as link, Word, report};
use adam_sdk::given::{self, Value};
use adam_sdk::kinds::tools::{self, Call};
use adam_sdk::link::Link;
use prost::Message as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use super::tests::{Fake, served};
use crate::Settings;

type Failed = Box<dyn Error + Send + Sync>;

const SOON: Duration = Duration::from_secs(20);

struct Core {
    words: UnixStream,
    urgent: UnixStream,
    _part: JoinSet<()>,
    unit: u32,
    device: u32,
}

impl Core {
    /// Starts the part for this server and says hello to it.
    async fn start(fake: Arc<Fake>) -> Result<Self, Failed> {
        let url = Value::Text(format!("http://{}", served(fake)?));
        let given = given::Part {
            name: "web".to_owned(),
            settings: [("url".to_owned(), url)].into(),
            ..given::Part::default()
        };
        let settings = Settings::read(&given)?;
        let (main, core) = StdUnixStream::pair()?;
        let (halt, urgent) = StdUnixStream::pair()?;
        core.set_nonblocking(true)?;
        urgent.set_nonblocking(true)?;
        let link = Link::words(main, halt)?;
        let mut part = JoinSet::new();
        part.spawn(async move {
            // What it ends with shows as words that do not come.
            let _ = crate::run(link, &given, settings).await;
        });
        let mut core = Self {
            words: UnixStream::from_std(core)?,
            urgent: UnixStream::from_std(urgent)?,
            _part: part,
            unit: 0,
            device: 0,
        };
        let W::Hello(_) = timeout(SOON, core.hear()).await?? else {
            return Err("no hello".into());
        };
        core.say(W::Hello(link::Hello {
            versions: vec![1],
            max_word: 1 << 20,
            lost_after_ms: 60_000,
            now_us: 1000,
            room: 1 << 20,
            can: vec![link::Addition::Flow.into(), link::Addition::Erase.into()],
            ..link::Hello::default()
        }))
        .await?;
        Ok(core)
    }

    /// Takes the unit that the part offers.
    async fn take(&mut self) -> Result<link::Register, Failed> {
        let register = self.register().await?;
        let unit = register.unit.clone().ok_or("no unit")?;
        self.unit = unit.number;
        self.device = register.devices.first().ok_or("no device")?.number;
        self.say(W::Registered(link::Registered {
            unit: unit.number,
            mark: 42,
            epoch: 1,
            taken: true,
            ..link::Registered::default()
        }))
        .await?;
        Ok(register)
    }

    async fn meet(fake: Arc<Fake>) -> Result<Self, Failed> {
        let mut core = Self::start(fake).await?;
        core.take().await?;
        core.list().await?;
        Ok(core)
    }

    async fn say(&mut self, word: W) -> Result<(), Failed> {
        let word = Word { word: Some(word) }.encode_to_vec();
        self.words.write_u32(u32::try_from(word.len())?).await?;
        Ok(self.words.write_all(&word).await?)
    }

    async fn hear(&mut self) -> Result<W, Failed> {
        from(&mut self.words).await
    }

    async fn register(&mut self) -> Result<link::Register, Failed> {
        timeout(SOON, async {
            loop {
                if let W::Register(register) = self.hear().await? {
                    return Ok(register);
                }
            }
        })
        .await?
    }

    async fn list(&mut self) -> Result<tools::ToolList, Failed> {
        timeout(SOON, async {
            loop {
                if let W::Event(event) = self.hear().await? {
                    return Ok(tools::ToolList::decode(&event.data)?);
                }
            }
        })
        .await?
    }

    /// The next thing said of an action: its number and what.
    async fn report(&mut self) -> Result<(u64, report::What), Failed> {
        timeout(SOON, async {
            loop {
                if let W::Report(report) = self.hear().await? {
                    let key = report.key.ok_or("a report of nothing")?;
                    return Ok((key.number, report.what.ok_or("an empty report")?));
                }
            }
        })
        .await?
    }

    async fn call(&mut self, origin: u64, number: u64) -> Result<(), Failed> {
        let call = Call {
            tool: "echo".to_owned(),
            arguments: "{}".to_owned(),
        };
        self.say(W::Act(link::Act {
            device: self.device,
            r#type: adam_sdk::kinds::messages::tools::action::CALL,
            key: Some(link::Key { origin, number }),
            retry: 1,
            arguments: call.encode().to_vec(),
            epoch: 1,
            ..link::Act::default()
        }))
        .await
    }

    async fn ask(&mut self, origin: u64, number: u64) -> Result<(), Failed> {
        self.say(W::Ask(link::Ask {
            key: Some(link::Key { origin, number }),
            retry: 1,
            device: self.device,
            from: 0,
        }))
        .await
    }

    async fn stop(&mut self, epoch: u32, what: link::stop::What) -> Result<(), Failed> {
        self.say(W::Stop(link::Stop {
            epoch,
            what: Some(what),
        }))
        .await
    }

    async fn halt(&mut self, epoch: u32) -> Result<(), Failed> {
        self.stop(epoch, link::stop::What::Halt(link::StopAll::default()))
            .await
    }

    /// The numbers that the answer to the stop of this epoch names. It comes the urgent way.
    async fn stopped(&mut self, epoch: u32) -> Result<Vec<u64>, Failed> {
        timeout(SOON, async {
            loop {
                if let W::Stopped(stopped) = from(&mut self.urgent).await?
                    && stopped.epoch == epoch
                {
                    return Ok(stopped.unsure.iter().map(|key| key.number).collect());
                }
            }
        })
        .await?
    }
}

async fn from(way: &mut UnixStream) -> Result<W, Failed> {
    let length = way.read_u32().await?;
    let mut bytes = vec![0; usize::try_from(length)?];
    way.read_exact(&mut bytes).await?;
    Ok(Word::decode(bytes.as_slice())?
        .word
        .ok_or("an empty word")?)
}

/// Waits until so many calls run at the server.
async fn running(fake: &Fake, calls: usize) -> Result<(), Failed> {
    Ok(timeout(SOON, async {
        while fake.running.load(Ordering::SeqCst) != calls {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?)
}

fn outcome(what: &report::What) -> Option<link::Outcome> {
    match what {
        report::What::Ended(ended) => Some(ended.outcome()),
        _ => None,
    }
}

#[tokio::test]
async fn a_server_that_was_never_reached_is_not_registered() -> Result<(), Failed> {
    let fake = Arc::new(Fake::default());
    fake.gone.store(true, Ordering::SeqCst);
    let mut core = Core::start(fake.clone()).await?;
    let early = timeout(Duration::from_millis(1500), core.register()).await;
    assert!(early.is_err(), "{early:?}");
    fake.gone.store(false, Ordering::SeqCst);
    let register = core.take().await?;
    assert_eq!(
        register.unit.map(|unit| unit.reach()),
        Some(link::Reach::Elsewhere)
    );
    Ok(())
}

#[tokio::test]
async fn the_device_is_away_while_its_server_is() -> Result<(), Failed> {
    let fake = Arc::new(Fake::default());
    let mut core = Core::meet(fake.clone()).await?;
    for (gone, away) in [(true, true), (false, false)] {
        fake.gone.store(gone, Ordering::SeqCst);
        let register = core.register().await?;
        let states: Vec<_> = register.devices.iter().map(link::Device::state).collect();
        assert_eq!(
            states
                .iter()
                .map(|s| *s == link::DeviceState::Away)
                .collect::<Vec<_>>(),
            [away]
        );
    }
    // What the server has is told again.
    assert_eq!(core.list().await?.tools.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_release_is_answered_and_a_call_goes_on_until_a_halt() -> Result<(), Failed> {
    let fake = Arc::new(Fake::default());
    let mut core = Core::meet(fake.clone()).await?;
    core.call(0xa, 1).await?;
    running(&fake, 1).await?;
    let release = link::stop::What::Release(link::StopRelease::default());
    core.stop(2, release).await?;
    assert_eq!(core.stopped(2).await?, Vec::<u64>::new());
    assert_eq!(fake.cancelled.load(Ordering::SeqCst), 0);
    core.halt(3).await?;
    assert_eq!(core.stopped(3).await?, [1]);
    let (number, what) = core.report().await?;
    assert_eq!(
        (number, outcome(&what)),
        (1, Some(link::Outcome::Unspecified))
    );
    // The server is told, and what has ended is named no more.
    timeout(SOON, async {
        while fake.cancelled.load(Ordering::SeqCst) == 0 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    core.halt(4).await?;
    assert_eq!(core.stopped(4).await?, Vec::<u64>::new());
    Ok(())
}

#[tokio::test]
async fn a_forgotten_conversation_is_erased_once_its_calls_have_ended() -> Result<(), Failed> {
    let fake = Arc::new(Fake::default());
    let mut core = Core::meet(fake.clone()).await?;
    core.call(0xa, 1).await?;
    core.call(0xb, 2).await?;
    running(&fake, 2).await?;
    let unit = core.unit;
    core.say(W::Erase(link::Erase { unit, origin: 0xa }))
        .await?;
    // Its end comes first: nothing of it runs any more when the answer says so.
    let mut ended = false;
    timeout(SOON, async {
        loop {
            match core.hear().await? {
                W::Report(report) => {
                    if matches!(report.what, Some(report::What::Ended(_))) {
                        assert_eq!(report.key.map(|key| key.number), Some(1));
                        // Broken off, and not left to run to its end.
                        assert_eq!(
                            outcome(&report.what.ok_or("none")?),
                            Some(link::Outcome::Unspecified)
                        );
                        ended = true;
                    }
                }
                W::Erased(erased) => {
                    assert_eq!((erased.unit, erased.origin), (unit, 0xa));
                    return Ok::<_, Failed>(());
                }
                _ => {}
            }
        }
    })
    .await??;
    assert!(ended);
    core.ask(0xa, 1).await?;
    let (_, what) = core.report().await?;
    assert_eq!(outcome(&what), Some(link::Outcome::Unspecified), "{what:?}");
    core.ask(0xb, 2).await?;
    let (number, what) = core.report().await?;
    assert_eq!(number, 2);
    assert!(matches!(what, report::What::Running(_)), "{what:?}");
    Ok(())
}

#[tokio::test]
async fn a_halt_is_answered_while_the_core_takes_nothing() -> Result<(), Failed> {
    let fake = Arc::new(Fake {
        wordy: true,
        ..Fake::default()
    });
    let mut core = Core::start(fake).await?;
    core.take().await?;
    // The list has begun to be written. It is longer than a socket holds, and is not read.
    timeout(SOON, core.words.readable()).await??;
    core.halt(2).await?;
    assert_eq!(core.stopped(2).await?, Vec::<u64>::new());
    Ok(())
}
