//! What the suites of the kinds `monitor`, `pointer` and `keyboard` share. The program under test is a
//! connection with one device of each, and the last two are seen on the first.
//!
//! What the monitor shows is one color, but for the pointer itself, and it shows another one after each
//! click and each text that comes in. What came in has to be in the file `came` in the check's folder, a
//! line for each: `down <button> at <x> <y>`, `up <button> at <x> <y>`,
//! `scroll <horizontal> <vertical> at <x> <y>`, `key <code> down`, `key <code> up`, and `text <JSON string>`,
//! where a text may come in parts.
//!
//! The check writes lines into the file `happens` there, and each has to happen once: `paint` is another
//! color, `size <width> <height>` a new size of the monitor, and `person comes` and `person goes` a person
//! who takes the devices and lets go of them.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::PoisonError;
use std::time::Duration;

use adam_contract::core::v1beta1::{Device, End, EndReason, Outcome as Ended, StreamEvent};
use adam_contract::monitor::v1alpha1::Picture;
use adam_contract::plugin::v1beta1::{
    Halt, Release, core_to_plugin, halt_to_plugin, plugin_to_core,
};
use adam_contract::pointer::v1alpha1::Position;
use adam_contract::pool::v1alpha1::Slot;
use adam_contract::pool::v1alpha1::SlotFree;
use prost::Message;

use crate::suite::bench::{Bench, Played};
use crate::suite::mail::SOON;
use crate::suite::{Failure, Outcome, Subject, ensure};

const HAPPENS: &str = "happens";
const CAME: &str = "came";
/// When nothing came for so long, the last picture is the newest.
const QUIET: Duration = Duration::from_millis(150);

/// A computer, and what the check has seen of it.
pub struct Room {
    pub bench: Bench,
    pub played: Played,
    pub monitor: Device,
    happened: String,
    newest: Option<Seen>,
    keys: u32,
}

/// A picture that was shown.
#[derive(Clone, Debug)]
pub struct Seen {
    pub event: StreamEvent,
    pub picture: Picture,
    pub slot: Slot,
}

/// A position.
pub fn at(x: u32, y: u32) -> Option<Position> {
    Some(Position { x, y })
}

/// It ended with this outcome and for this reason.
pub fn is(end: &End, outcome: Ended, reason: EndReason) -> Outcome {
    ensure(
        end.outcome() == outcome && end.reason() == reason,
        format!(
            "it ended {:?}, {:?}: {}",
            end.outcome(),
            end.reason(),
            end.message
        ),
    )
}

/// All that came in so far.
pub fn came(bench: &Bench) -> std::io::Result<String> {
    Ok(bench.work.read_text(CAME)?.unwrap_or_default())
}

impl Room {
    pub async fn new(subject: Subject) -> Result<Self, Failure> {
        let mut bench = Bench::new(subject).await?;
        bench.work.write(HAPPENS, "")?;
        let played = bench.connect(Vec::new()).await?;
        let monitor = played.device("monitor")?;
        Ok(Self {
            bench,
            played,
            monitor,
            happened: String::new(),
            newest: None,
            keys: 0,
        })
    }

    /// Lets this happen without the brain.
    pub fn happens(&mut self, line: &str) -> Outcome {
        self.happened.push_str(line);
        self.happened.push('\n');
        self.bench.work.write(HAPPENS, &self.happened)?;
        Ok(())
    }

    // The monitor.

    /// The next picture, whose slot the check holds from now on.
    pub async fn picture(&self) -> Result<Seen, Failure> {
        let event = self.event(&self.monitor, "picture").await?;
        let picture = Picture::decode(event.data.clone())?;
        let size = picture.size.unwrap_or_default();
        let sides = 1..=16_384;
        ensure(
            sides.contains(&size.width) && sides.contains(&size.height),
            format!("{size:?} is no size"),
        )?;
        ensure(
            picture.stride >= size.width * 4,
            format!(
                "a row of {} pixels has {} bytes",
                size.width, picture.stride
            ),
        )?;
        let slot = event.slot.ok_or("the picture is in no slot")?;
        let all = u64::from(picture.stride) * u64::from(size.height);
        ensure(
            slot.length == all && picture.pixels.is_empty(),
            format!("the slot has {} bytes, and the picture {all}", slot.length),
        )?;
        Ok(Seen {
            event,
            picture,
            slot,
        })
    }

    /// An event of a stream of a device, whose message has this type.
    pub async fn event(&self, device: &Device, stream: &str) -> Result<StreamEvent, Failure> {
        let number = device.number;
        self.played
            .mail
            .wait(
                &format!("an event of `{stream}`"),
                |message| match &message.message {
                    Some(plugin_to_core::Message::StreamPiece(piece)) => piece
                        .event
                        .clone()
                        .filter(|event| event.device_number == number && event.stream == stream),
                    _ => None,
                },
            )
            .await
    }

    /// Nobody reads the slot of this picture any more.
    pub fn free(&self, seen: &Seen) {
        let free = SlotFree {
            pool: seen.slot.pool,
            slot: seen.slot.slot,
        };
        self.played.tell(core_to_plugin::Message::SlotFree(free));
    }

    /// Bytes of a picture, as they are in the shared memory now.
    pub fn pixels(&self, seen: &Seen) -> Result<Vec<u8>, Failure> {
        let pools = self.played.pools.lock();
        let pools = pools.unwrap_or_else(PoisonError::into_inner);
        let (offer, memory) = pools
            .get(&seen.slot.pool)
            .ok_or("the picture is in a pool that was not handed over")?;
        ensure(
            seen.slot.slot < offer.slots && offer.device_number == self.monitor.number,
            format!("{:?} is not in {offer:?}", seen.slot),
        )?;
        let mut pixels = vec![0; usize::try_from(seen.slot.length)?];
        let from = u64::from(seen.slot.slot) * offer.slot_bytes;
        File::from(memory.try_clone()?).read_exact_at(&mut pixels, from)?;
        Ok(pixels)
    }

    /// The color that a picture shows, looked at where no check puts the pointer.
    pub fn color(&self, seen: &Seen) -> Result<[u8; 3], Failure> {
        let pixels = self.pixels(seen)?;
        let first = pixels.first_chunk::<3>().copied();
        first.ok_or_else(|| Failure("the picture has no pixel".to_owned()))
    }

    /// Looks until nothing more comes, and returns the newest picture. Those before it are given back.
    pub async fn looks(&mut self) -> Result<Seen, Failure> {
        loop {
            let next = self.picture();
            match (tokio::time::timeout(QUIET, next).await, &self.newest) {
                (Ok(seen), _) => {
                    if let Some(before) = self.newest.replace(seen?) {
                        self.free(&before);
                    }
                }
                (Err(_), Some(newest)) => return Ok(newest.clone()),
                (Err(_), None) => {
                    let first = self.picture().await?;
                    self.newest = Some(first);
                }
            }
        }
    }

    /// The same, once there is a picture after this one.
    pub async fn looks_after(&mut self, before: &Seen) -> Result<Seen, Failure> {
        let newer = async {
            loop {
                let seen = self.looks().await?;
                if seen.event.sequence > before.event.sequence {
                    return Ok(seen);
                }
            }
        };
        let none = |_| Failure("no picture came after what happened".to_owned());
        tokio::time::timeout(SOON, newer).await.map_err(none)?
    }

    // What came in.

    /// Waits until all that came in, a line for each, is so.
    pub async fn hears(&self, what: &str, is_so: impl Fn(&str) -> bool) -> Result<String, Failure> {
        let until = tokio::time::Instant::now() + SOON;
        loop {
            let came = came(&self.bench)?;
            if is_so(&came) {
                return Ok(came);
            }
            ensure(
                tokio::time::Instant::now() < until,
                format!("nothing came in of: {what}. It was:\n{came}"),
            )?;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    // What the brain does.

    /// Does an action that was decided from this picture, or from none, and waits for its end.
    pub async fn does(
        &mut self,
        device: &Device,
        action: &str,
        arguments: &impl Message,
        from: Option<&Seen>,
    ) -> Result<End, Failure> {
        let key = self.sends(device, action, arguments, from);
        let end = self.played.end_of(&key, 1).await?;
        end.ok_or_else(|| Failure(format!("{action} was not started")))
    }

    /// The same without waiting. Returns its key.
    pub fn sends(
        &mut self,
        device: &Device,
        action: &str,
        arguments: &impl Message,
        from: Option<&Seen>,
    ) -> String {
        self.keys += 1;
        let key = format!("k-{}", self.keys);
        let mut act = self.played.action(device, action, arguments, &key, 1);
        super::connection::change(&mut act, |content| {
            content.observation = from.map_or(0, |seen| seen.event.sequence);
        });
        self.played.act(act);
        key
    }

    /// Stops all, and waits for the answer.
    pub async fn stops(&self, how: Stop) -> Outcome {
        let epoch = 7;
        self.played.tell_halt(match how {
            Stop::Halt => halt_to_plugin::Message::Halt(Halt { epoch }),
            Stop::Release => halt_to_plugin::Message::Release(Release {
                device_numbers: self.played.devices.values().map(|d| d.number).collect(),
                epoch,
                handed_over: false,
            }),
            Stop::CoreGone => {
                self.played.hang_up()?;
                return Ok(());
            }
        });
        self.played.halt_done(epoch).await.map(|_| ())
    }
}

/// What lets all go that is held.
#[derive(Clone, Copy, Debug)]
pub enum Stop {
    Halt,
    Release,
    CoreGone,
}
