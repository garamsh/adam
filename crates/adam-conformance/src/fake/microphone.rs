//! A fake microphone's connection, with the kind `microphone`.
//!
//! From its registration on it hears the samples in the file of the setting `sound`, once, and silence
//! after them.

use std::time::Duration;

use adam_contract::core::v1alpha1::StreamEvent;
use adam_contract::microphone::v1alpha1::{Format, Sound, Values};
use adam_contract::plugin::v1alpha1::{
    DeviceOffer, Reach, RegisterUnit, StartInfo, StreamPiece, core_to_plugin, plugin_to_core,
};
use adam_sdk::session::{Event, Session};
use prost::Message;
use tokio::time::{Instant, MissedTickBehavior, interval};

use crate::fake::{FakeError, Faults, forgetful, text_setting};

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "counts-bytes",
    "sends-long-pieces",
    "stops-at-a-halt",
    "tells-when-it-sends",
];

const FORMAT: Format = Format {
    rate: 16_000,
    channels: 1,
};
const FRAME: usize = 2;
const TICK: Duration = Duration::from_millis(20);
/// Longer pieces make a wrong time plain.
const SLOW_TICK: Duration = Duration::from_millis(90);
const LONG_TICK: Duration = Duration::from_millis(250);

/// Since when it hears, and what it has sent.
struct Hearing {
    device_number: u64,
    since: Instant,
    since_ns: i64,
    samples: u64,
    pieces: u64,
}

/// Runs the plugin until the core is lost.
pub async fn run(mut session: Session, info: &StartInfo, faults: &Faults) -> Result<(), FakeError> {
    let sound = match text_setting(info, "sound") {
        Some(path) => std::fs::read(path)?,
        None => Vec::new(),
    };
    let out = session.outbox();
    let values = Values {
        format: Some(FORMAT),
    };
    session
        .register(RegisterUnit {
            unit: info.plugin.clone(),
            identity: None,
            devices: vec![DeviceOffer {
                name: format!("{}.microphone", info.plugin),
                kind: session.kind("adam.garam.sh/microphone/v1alpha1"),
                values: values.encode_to_vec().into(),
                ..DeviceOffer::default()
            }],
            reach: Reach::Elsewhere.into(),
        })
        .await?;
    let mut tick = interval(if faults.has("sends-long-pieces") {
        LONG_TICK
    } else if faults.has("tells-when-it-sends") {
        SLOW_TICK
    } else {
        TICK
    });
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut hearing: Option<Hearing> = None;
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event? {
                Event::Halt { epoch } => {
                    if faults.has("stops-at-a-halt") {
                        hearing = None;
                    }
                    session.halt_done(epoch).await?;
                }
                Event::Release { epoch, .. } => session.halt_done(epoch).await?,
                // Its kind has no action.
                Event::Act(_) | Event::Piece(_) | Event::Cut(_) => {}
                Event::Message(core_to_plugin::Message::UnitRegistered(registered)) => {
                    hearing = registered.device_numbers.first().map(|&device_number| Hearing {
                        device_number,
                        since: Instant::now(),
                        since_ns: session.clock().now_ns(),
                        samples: 0,
                        pieces: 0,
                    });
                }
                Event::Message(message) => forgetful::answer(&out, message).await?,
            },
            _ = tick.tick() => {
                let now_ns = session.clock().now_ns();
                let Some(event) = hearing.as_mut().and_then(|h| h.next(&sound, now_ns, faults)) else {
                    continue;
                };
                out.send(plugin_to_core::Message::StreamPiece(StreamPiece {
                    event: Some(event),
                }))
                .await?;
            }
        }
    }
}

impl Hearing {
    /// What was heard since the piece before, once it is 10 ms long.
    fn next(&mut self, sound: &[u8], now_ns: i64, faults: &Faults) -> Option<StreamEvent> {
        let rate = u64::from(FORMAT.rate);
        let until = self.since.elapsed().as_micros() as u64 * rate / 1_000_000;
        let longest = if faults.has("sends-long-pieces") {
            rate
        } else {
            rate / 10
        };
        let count = (until - self.samples).min(longest);
        if count < rate / 100 {
            return None;
        }
        let from = self.samples as usize * FRAME;
        let samples = (from..from + count as usize * FRAME)
            .map(|at| sound.get(at).copied().unwrap_or(0))
            .collect::<Vec<u8>>();
        let position = if faults.has("counts-bytes") {
            self.samples * FRAME as u64
        } else {
            self.samples
        };
        let heard_ns = self.since_ns + (self.samples * 1_000_000_000 / rate) as i64;
        self.samples += count;
        self.pieces += 1;
        let data = Sound {
            position,
            samples: samples.into(),
        };
        Some(StreamEvent {
            device_number: self.device_number,
            stream: "sound".to_owned(),
            sequence: self.pieces,
            happened_ns: if faults.has("tells-when-it-sends") {
                now_ns
            } else {
                heard_ns
            },
            data: data.encode_to_vec().into(),
            ..StreamEvent::default()
        })
    }
}
