//! A microphone and a speaker in one program, with no hardware, for a brain that talks. The microphone
//! plays two recordings into the body, and the second one starts a set time after the speaker gave the
//! first sound of the answer, so that it speaks into it. The speaker plays at the pace of a real one and
//! writes what was heard to a file, without the silence between.
//!
//! The devices attach as a connection plugin or as a host's own. [`run`] is the same for both.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;

use adam_contract::core::v1alpha1::{DeviceLimits, End, EndReason, Outcome, StreamEvent};
use adam_contract::kind::{Package, PackageError};
use adam_contract::microphone::v1alpha1 as microphone_kind;
use adam_contract::plugin::v1alpha1::{
    ActionReport, ActionsErased, ActionsForgotten, DeviceOffer, Hello, OpenAnswer, Reach, Reached,
    RegisterUnit, Role, StreamPiece, Unknown, action_report::Report, core_to_plugin,
    open_answer::Answer, plugin_to_core,
};
use adam_contract::speaker::v1alpha1::{
    Format, Play, PlayFailure, PlayFailureReason, Sound, Values,
};
use adam_sdk::receive::{Action, Piece};
use adam_sdk::session::{CONTRACT, Event, Outbox, Session, SessionError};
use prost::Message;
use tokio::time::{MissedTickBehavior, interval};

use crate::microphone::Microphone;
use crate::speaker::{MAX_AHEAD, Output, Speaker, Told};

pub mod microphone;
pub mod speaker;

/// Samples in a second, of both devices.
pub const RATE: u64 = 24_000;
/// Bytes of a sample: 16 bits, one channel.
const FRAME: usize = 2;
const NANOSECONDS: u64 = 1_000_000_000;

const MICROPHONE: &str = "adam.garam.sh/microphone/v1alpha1";
const SPEAKER: &str = "adam.garam.sh/speaker/v1alpha1";
/// How often it looks what was heard.
const TICK: Duration = Duration::from_millis(5);

/// How many samples this time holds.
fn samples(nanoseconds: i64) -> u64 {
    let time = u128::try_from(nanoseconds).unwrap_or(0);
    (time * u128::from(RATE) / u128::from(NANOSECONDS)) as u64
}

/// How long these samples are.
fn nanoseconds(samples: u64) -> i64 {
    (u128::from(samples) * u128::from(NANOSECONDS) / u128::from(RATE)) as i64
}

/// Why it gave up.
#[derive(Debug, thiserror::Error)]
pub enum SoundError {
    /// A file.
    #[error("{0}: {1}")]
    File(PathBuf, #[source] io::Error),
    /// The session with the core.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// A package of a kind.
    #[error(transparent)]
    Package(#[from] PackageError),
    /// A setting.
    #[error("the setting `{0}` {1}")]
    Setting(&'static str, &'static str),
    /// The core does not take the devices.
    #[error("the core refused the devices: {0}")]
    Refused(String),
}

/// What it hears, and where it writes what is heard of it. The recordings are samples as the devices
/// have them: signed 16 bits, little-endian, 24000 in a second, one channel, with no header.
#[derive(Debug)]
pub struct Sounds {
    first: Vec<u8>,
    second: Vec<u8>,
    second_after: Duration,
    heard: File,
    heard_at: PathBuf,
}

impl Sounds {
    /// From the settings `first`, `second`, `second_after_ms` and `heard`: two files, a number and the
    /// file that is written to. What is in that file stays.
    pub fn from_settings(
        setting: impl Fn(&'static str) -> Option<String>,
    ) -> Result<Self, SoundError> {
        let needed = |name| setting(name).ok_or(SoundError::Setting(name, "is needed"));
        let read = |name| {
            let path = PathBuf::from(needed(name)?);
            std::fs::read(&path).map_err(|error| SoundError::File(path, error))
        };
        let after = needed("second_after_ms")?
            .parse()
            .map_err(|_| SoundError::Setting("second_after_ms", "is not a whole number"))?;
        let heard_at = PathBuf::from(needed("heard")?);
        Ok(Self {
            first: read("first")?,
            second: read("second")?,
            second_after: Duration::from_millis(after),
            heard: OpenOptions::new()
                .create(true)
                .append(true)
                .open(&heard_at)
                .map_err(|error| SoundError::File(heard_at.clone(), error))?,
            heard_at,
        })
    }
}

/// What both devices need to say of themselves, and the first message.
pub fn hello() -> Result<(Hello, Vec<Package>), SoundError> {
    let packages: Vec<Package> = Package::common()?
        .into_iter()
        .filter(|package| [MICROPHONE, SPEAKER].contains(&package.version.name.as_str()))
        .collect();
    let hello = Hello {
        contract: CONTRACT.to_owned(),
        program: env!("CARGO_PKG_NAME").to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        role: Role::Connection.into(),
        kinds: packages.iter().map(|p| p.version.clone()).collect(),
        features: Vec::new(),
    };
    Ok((hello, packages))
}

/// Registers the two devices of `connection` and lets them hear and play until the core is gone.
pub async fn run(mut session: Session, connection: &str, sounds: Sounds) -> Result<(), SoundError> {
    session.register(registration(&session, connection)).await?;
    let out = session.outbox();
    let mut heard = sounds.heard;
    let mut recordings = Some((sounds.first, sounds.second));
    // The number of the device, and what it hears.
    let mut hearing: Option<(u64, Microphone)> = None;
    let mut pieces = 0;
    let mut speaker = Speaker::default();
    let mut tick = interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event? {
                // The cuts of the outputs that stop came before.
                Event::Halt { epoch } | Event::Release { epoch, .. } => {
                    session.halt_done(epoch).await?;
                }
                Event::Act(action) => open(&out, &mut speaker, action).await?,
                Event::Piece(piece) => take(&out, &mut speaker, piece).await?,
                Event::Cut(cut) => {
                    let output = Output { repeat_key: cut.repeat_key, sending: cut.sending };
                    stop(&out, &mut speaker, output, cut.end).await?;
                }
                Event::Message(core_to_plugin::Message::CancelSending(cancel)) => {
                    let end = End {
                        outcome: Outcome::Cancelled.into(),
                        reason: if cancel.halt { EndReason::Halt } else { EndReason::Cancel }.into(),
                        ..End::default()
                    };
                    let output = Output { repeat_key: cancel.repeat_key, sending: cancel.sending };
                    stop(&out, &mut speaker, output, end).await?;
                }
                Event::Message(core_to_plugin::Message::UnitRegistered(registered)) => {
                    // The microphone is the first device that was offered.
                    let number = registered.device_numbers.first();
                    if let (Some(&number), Some((first, second))) = (number, recordings.take()) {
                        let since_ns = session.clock().now_ns();
                        let after = sounds.second_after;
                        hearing = Some((number, Microphone::new(first, second, after, since_ns)));
                    }
                }
                Event::Message(core_to_plugin::Message::UnitRefused(refused)) => {
                    return Err(SoundError::Refused(refused.reason));
                }
                Event::Message(message) => forgets(&out, message).await?,
                // An event of a later version.
                _ => {}
            },
            _ = tick.tick() => {
                let now_ns = session.clock().now_ns();
                let played = speaker.play(now_ns);
                heard
                    .write_all(&played.samples)
                    .map_err(|error| SoundError::File(sounds.heard_at.clone(), error))?;
                for told in played.told {
                    tell(&out, told).await?;
                }
                let Some((device_number, microphone)) = &mut hearing else {
                    continue;
                };
                if let Some(began_ns) = played.began_ns {
                    microphone.answered(began_ns);
                }
                while let Some(piece) = microphone.hear(now_ns) {
                    pieces += 1;
                    let data = microphone_kind::Sound {
                        position: piece.position,
                        samples: piece.samples.into(),
                    };
                    let event = StreamEvent {
                        device_number: *device_number,
                        stream: "sound".to_owned(),
                        sequence: pieces,
                        happened_ns: piece.happened_ns,
                        data: data.encode_to_vec().into(),
                        ..StreamEvent::default()
                    };
                    let piece = StreamPiece { event: Some(event) };
                    out.send(plugin_to_core::Message::StreamPiece(piece)).await?;
                }
            }
        }
    }
}

fn registration(session: &Session, connection: &str) -> RegisterUnit {
    let format = Format {
        rate: RATE as u32,
        channels: 1,
    };
    let hears = microphone_kind::Values {
        format: Some(microphone_kind::Format {
            rate: format.rate,
            channels: format.channels,
        }),
    };
    let plays = Values {
        formats: vec![format],
    };
    RegisterUnit {
        unit: connection.to_owned(),
        identity: None,
        devices: vec![
            DeviceOffer {
                name: format!("{connection}.microphone"),
                kind: session.kind(MICROPHONE),
                values: hears.encode_to_vec().into(),
                ..DeviceOffer::default()
            },
            DeviceOffer {
                name: format!("{connection}.speaker"),
                kind: session.kind(SPEAKER),
                values: plays.encode_to_vec().into(),
                limits: Some(DeviceLimits {
                    max_ahead: MAX_AHEAD,
                    ..DeviceLimits::default()
                }),
                ..DeviceOffer::default()
            },
        ],
        reach: Reach::Elsewhere.into(),
    }
}

async fn open(out: &Outbox, speaker: &mut Speaker, action: Action) -> Result<(), SessionError> {
    let format = Play::decode(action.arguments).unwrap_or_default().format;
    let output = Output {
        repeat_key: action.repeat_key,
        sending: action.sending,
    };
    if format.is_some_and(|format| u64::from(format.rate) == RATE && format.channels == 1) {
        speaker.open(output);
        return Ok(());
    }
    let failure = PlayFailure {
        reason: PlayFailureReason::Format.into(),
    };
    let end = End {
        outcome: Outcome::Failed.into(),
        reason: EndReason::Kind.into(),
        message: "it does not play this format".to_owned(),
        detail: failure.encode_to_vec().into(),
        position: Some(0),
        ..End::default()
    };
    report(out, output, Report::Ended(end)).await
}

async fn take(out: &Outbox, speaker: &mut Speaker, piece: Piece) -> Result<(), SessionError> {
    let output = Output {
        repeat_key: piece.repeat_key,
        sending: piece.sending,
    };
    let samples = Sound::decode(piece.data).unwrap_or_default().samples;
    if piece.next_position - piece.position == (samples.len() / FRAME) as u64
        && samples.len().is_multiple_of(FRAME)
    {
        speaker.take(&output, &samples, piece.last);
        return Ok(());
    }
    let end = End {
        outcome: Outcome::Failed.into(),
        reason: EndReason::Invalid.into(),
        message: "the piece has another number of samples than its positions say".to_owned(),
        ..End::default()
    };
    stop(out, speaker, output, end).await
}

/// Stops an output where it is. Of one that is over there is nothing to stop.
async fn stop(
    out: &Outbox,
    speaker: &mut Speaker,
    output: Output,
    mut end: End,
) -> Result<(), SessionError> {
    let Some(heard) = speaker.stop(&output) else {
        return Ok(());
    };
    end.position = Some(heard);
    report(out, output, Report::Ended(end)).await
}

async fn tell(out: &Outbox, told: Told) -> Result<(), SessionError> {
    match told {
        Told::Reached(output, position) => {
            report(out, output, Report::Reached(Reached { position })).await
        }
        Told::Done(output, position) => {
            let end = End {
                outcome: Outcome::Done.into(),
                position: Some(position),
                ..End::default()
            };
            report(out, output, Report::Ended(end)).await
        }
    }
}

async fn report(out: &Outbox, output: Output, report: Report) -> Result<(), SessionError> {
    let report = ActionReport {
        repeat_key: output.repeat_key,
        sending: output.sending,
        report: Some(report),
    };
    out.send(plugin_to_core::Message::ActionReport(report))
        .await
}

/// Answers what the core asks of a run before this one: nothing is known of it, since nothing is kept.
async fn forgets(out: &Outbox, message: core_to_plugin::Message) -> Result<(), SessionError> {
    match message {
        core_to_plugin::Message::AskOpen(ask) => {
            for open in ask.sendings {
                let answer = OpenAnswer {
                    repeat_key: open.repeat_key,
                    sending: open.sending,
                    answer: Some(Answer::Unknown(Unknown {})),
                };
                out.send(plugin_to_core::Message::OpenAnswer(answer))
                    .await?;
            }
            Ok(())
        }
        core_to_plugin::Message::ForgetActions(forget) => {
            let forgotten = ActionsForgotten {
                unit: forget.unit,
                repeat_keys: forget.repeat_keys,
            };
            out.send(plugin_to_core::Message::ActionsForgotten(forgotten))
                .await
        }
        // The cuts of its outputs came before.
        core_to_plugin::Message::EraseActions(erase) => {
            let erased = ActionsErased {
                unit: erase.unit,
                key_prefix: erase.key_prefix,
            };
            out.send(plugin_to_core::Message::ActionsErased(erased))
                .await
        }
        _ => Ok(()),
    }
}
