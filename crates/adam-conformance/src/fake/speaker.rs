//! A fake loudspeaker's connection, with the kind `speaker`.
//!
//! It plays as fast as a real one, and writes what is heard to the file of the setting `heard`, without
//! the silence between.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::time::Duration;

use adam_contract::core::v1alpha1::{DeviceLimits, End, EndReason, Outcome};
use adam_contract::plugin::v1alpha1::{
    DeviceOffer, Reach, Reached, RegisterUnit, StartInfo, action_report::Report, core_to_plugin,
};
use adam_contract::speaker::v1alpha1::{
    Format, Play, PlayFailure, PlayFailureReason, Sound, Values,
};
use adam_sdk::receive::{Action, Cut, Piece};
use adam_sdk::session::{Event, Outbox, Session, SessionError};
use bytes::Bytes;
use prost::Message;
use tokio::time::{Instant, MissedTickBehavior, interval};

use crate::fake::{FakeError, Faults, forgetful, text_setting};

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "ignores-cancel",
    "ignores-halt",
    "outlives-its-brain",
    "plays-all-at-once",
    "says-all-was-heard",
    "takes-any-format",
    "takes-any-sound",
];

const FORMATS: [Format; 2] = [
    Format {
        rate: 24_000,
        channels: 1,
    },
    Format {
        rate: 48_000,
        channels: 2,
    },
];
/// Two seconds of the first format.
const MAX_AHEAD: u64 = 48_000;
const TICK: Duration = Duration::from_millis(5);

/// A `play` that has not ended.
struct Playing {
    key: String,
    sending: u32,
    format: Format,
    /// What has come and is not heard yet.
    waits: Vec<u8>,
    sent: u64,
    heard: u64,
    /// The position that was last told.
    told: u64,
    whole: bool,
}

impl Playing {
    fn frame(&self) -> usize {
        frame(self.format)
    }
}

fn frame(format: Format) -> usize {
    2 * format.channels as usize
}

struct Speaker {
    out: Outbox,
    faults: Faults,
    heard: Option<File>,
    plays: VecDeque<Playing>,
    /// Until when the sound went that was heard last.
    until: Instant,
}

/// Runs the plugin until the core is lost.
pub async fn run(mut session: Session, info: &StartInfo, faults: Faults) -> Result<(), FakeError> {
    let heard = text_setting(info, "heard")
        .map(|path| OpenOptions::new().create(true).append(true).open(path))
        .transpose()?;
    let values = Values {
        formats: FORMATS.to_vec(),
    };
    session
        .register(RegisterUnit {
            unit: info.plugin.clone(),
            identity: None,
            devices: vec![DeviceOffer {
                name: format!("{}.speaker", info.plugin),
                kind: session.kind("adam.garam.sh/speaker/v1alpha1"),
                values: values.encode_to_vec().into(),
                limits: Some(DeviceLimits {
                    max_ahead: MAX_AHEAD,
                    ..DeviceLimits::default()
                }),
                ..DeviceOffer::default()
            }],
            reach: Reach::Elsewhere.into(),
        })
        .await?;
    let mut speaker = Speaker {
        out: session.outbox(),
        faults,
        heard,
        plays: VecDeque::new(),
        until: Instant::now(),
    };
    let mut tick = interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event? {
                Event::Halt { epoch } => {
                    if !speaker.faults.has("ignores-halt") {
                        speaker.stop_all(EndReason::Halt).await?;
                    }
                    session.halt_done(epoch).await?;
                }
                Event::Release { epoch, .. } => session.halt_done(epoch).await?,
                Event::Act(action) => speaker.open(action).await?,
                Event::Piece(piece) => speaker.take(piece).await?,
                Event::Cut(cut) => speaker.cut(cut).await?,
                Event::Message(core_to_plugin::Message::CancelSending(cancel)) => {
                    let reason = if cancel.halt { EndReason::Halt } else { EndReason::Cancel };
                    speaker.stop(&cancel.repeat_key, cancel.sending, cancelled(reason)).await?;
                }
                Event::Message(message) => forgetful::answer(&speaker.out, message).await?,
            },
            _ = tick.tick() => speaker.play().await?,
        }
    }
}

fn cancelled(reason: EndReason) -> End {
    End {
        outcome: Outcome::Cancelled.into(),
        reason: reason.into(),
        ..End::default()
    }
}

impl Speaker {
    async fn open(&mut self, action: Action) -> Result<(), FakeError> {
        let play = Play::decode(action.arguments).unwrap_or_default();
        let format = play.format.unwrap_or_default();
        if !FORMATS.contains(&format) && !self.faults.has("takes-any-format") {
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
            forgetful::report(
                &self.out,
                &action.repeat_key,
                action.sending,
                Report::Ended(end),
            )
            .await?;
            return Ok(());
        }
        self.plays.push_back(Playing {
            key: action.repeat_key,
            sending: action.sending,
            format,
            waits: Vec::new(),
            sent: 0,
            heard: 0,
            told: 0,
            whole: false,
        });
        Ok(())
    }

    async fn take(&mut self, piece: Piece) -> Result<(), FakeError> {
        let of =
            |play: &&mut Playing| play.key == piece.repeat_key && play.sending == piece.sending;
        let Some(play) = self.plays.iter_mut().find(of) else {
            return Ok(());
        };
        let samples = if piece.data.is_empty() {
            Bytes::new()
        } else {
            Sound::decode(piece.data).unwrap_or_default().samples
        };
        let says = usize::try_from(piece.next_position - piece.position)
            .ok()
            .and_then(|samples| samples.checked_mul(play.frame()));
        if says != Some(samples.len()) && !self.faults.has("takes-any-sound") {
            let end = End {
                outcome: Outcome::Failed.into(),
                reason: EndReason::Invalid.into(),
                message: "the piece has another number of samples than its positions say"
                    .to_owned(),
                ..End::default()
            };
            return self.stop(&piece.repeat_key, piece.sending, end).await;
        }
        play.waits.extend_from_slice(&samples);
        play.sent = piece.next_position;
        play.whole = piece.last;
        Ok(())
    }

    async fn cut(&mut self, cut: Cut) -> Result<(), FakeError> {
        let brain_gone = cut.end.reason() == EndReason::SenderGone;
        if brain_gone && self.faults.has("outlives-its-brain") {
            return Ok(());
        }
        self.stop(&cut.repeat_key, cut.sending, cut.end).await
    }

    async fn stop_all(&mut self, reason: EndReason) -> Result<(), FakeError> {
        while let Some(play) = self.plays.pop_front() {
            self.ends(play, cancelled(reason)).await?;
        }
        Ok(())
    }

    /// Stops it where it is. Of one that has ended there is nothing to stop.
    async fn stop(&mut self, key: &str, sending: u32, end: End) -> Result<(), FakeError> {
        let is_cancel = end.reason() == EndReason::Cancel;
        if is_cancel && self.faults.has("ignores-cancel") {
            return Ok(());
        }
        let of = |play: &Playing| play.key == key && play.sending == sending;
        let at = self.plays.iter().position(of);
        if let Some(play) = at.and_then(|at| self.plays.remove(at)) {
            self.ends(play, end).await?;
        }
        Ok(())
    }

    async fn ends(&self, play: Playing, mut end: End) -> Result<(), SessionError> {
        let all = self.faults.has("says-all-was-heard");
        end.position = Some(if all { play.sent } else { play.heard });
        forgetful::report(&self.out, &play.key, play.sending, Report::Ended(end)).await
    }

    /// Lets be heard what the time since the last call has room for.
    async fn play(&mut self) -> Result<(), FakeError> {
        let now = Instant::now();
        let at_once = self.faults.has("plays-all-at-once");
        let mut over = Vec::new();
        for (at, play) in self.plays.iter_mut().enumerate() {
            let time = now.duration_since(self.until).as_secs_f64();
            // A play that begins now begins with this tick.
            let room = (time * f64::from(play.format.rate)).round() as usize * play.frame();
            let bytes = room.min(play.waits.len());
            let heard: Vec<u8> = play.waits.drain(..bytes).collect();
            write(self.heard.as_mut(), &heard)?;
            play.heard += (heard.len() / play.frame()) as u64;
            let dry = play.waits.is_empty();
            if play.whole && dry {
                over.push(at);
            } else if play.heard - play.told >= u64::from(play.format.rate / 20)
                || (dry && play.heard > play.told)
            {
                play.told = play.heard;
                let reached = Report::Reached(Reached {
                    position: play.heard,
                });
                forgetful::report(&self.out, &play.key, play.sending, reached).await?;
            }
            if !at_once {
                break;
            }
        }
        self.until = now;
        for at in over.into_iter().rev() {
            if let Some(play) = self.plays.remove(at) {
                let end = End {
                    outcome: Outcome::Done.into(),
                    ..End::default()
                };
                self.ends(play, end).await?;
            }
        }
        Ok(())
    }
}

fn write(file: Option<&mut File>, heard: &[u8]) -> io::Result<()> {
    file.map_or(Ok(()), |file| file.write_all(heard))
}
