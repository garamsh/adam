//! The suite of the kind `microphone`: the program under test is a connection to a microphone.
//!
//! The microphone has to hear the samples in the file `sound` in the check's folder, once, in the format
//! that it says, from a moment on that is not before the registration.

use adam_contract::core::v1alpha1::{Device, EndReason, Outcome as Ended, StreamEvent};
use adam_contract::microphone::v1alpha1::{Format, Sound, Values};
use adam_contract::plugin::v1alpha1::{Halt, halt_to_plugin, plugin_to_core};
use prost::Message;

use crate::suite::bench::{Bench, Played};
use crate::suite::place::now_ns;
use crate::suite::{Check, Failure, Outcome, Subject, connection, ensure};

const SECOND_NS: i64 = 1_000_000_000;
/// How far the times of two pieces may be from what their positions say.
const JITTER_NS: i64 = 50_000_000;

const SOUND: &str = "sound";

/// Samples of which each tells its place. They are over within a second in every format.
fn sound() -> Vec<u8> {
    (1..=16_000i16).flat_map(i16::to_le_bytes).collect()
}

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = connection::of_every_kind(|bench| {
        bench.work.write(SOUND, sound())?;
        Ok(())
    });
    checks.extend([
        Check::new("it says in which format it hears", says),
        Check::new(
            "its pieces are of 10 ms to 100 ms, one after another",
            pieces,
        ),
        Check::new("a position says where in the sound a piece is", positions),
        Check::new("the time of a piece is that of its first sample", times),
        Check::new("a halt does not stop the sound", halted),
        Check::new("it takes no action", no_action),
    ]);
    checks
}

/// A microphone that hears [`sound`].
struct Room {
    #[expect(dead_code, reason = "all of it ends when this is dropped")]
    bench: Bench,
    played: Played,
    device: Device,
    format: Format,
    sound: Vec<u8>,
}

/// A piece with what came around it.
struct Heard {
    event: StreamEvent,
    sound: Sound,
}

impl Room {
    async fn new(subject: Subject) -> Result<Self, Failure> {
        let mut bench = Bench::new(subject).await?;
        let sound = sound();
        bench.work.write(SOUND, &sound)?;
        let played = bench.connect(Vec::new()).await?;
        let device = played.device("microphone")?;
        let format = Values::decode(device.values.clone())?.format;
        let format = format.ok_or_else(|| Failure("it names no format".to_owned()))?;
        ensure(
            format.rate >= 1000 && format.channels >= 1,
            format!("{format:?} is no format"),
        )?;
        Ok(Self {
            bench,
            played,
            device,
            format,
            sound,
        })
    }

    async fn piece(&self) -> Result<Heard, Failure> {
        let number = self.device.number;
        let event = self
            .played
            .mail
            .wait("a piece of the sound", |message| match &message.message {
                Some(plugin_to_core::Message::StreamPiece(piece)) => piece
                    .event
                    .clone()
                    .filter(|event| event.device_number == number && event.stream == "sound"),
                _ => None,
            })
            .await?;
        let sound = Sound::decode(event.data.clone())?;
        Ok(Heard { event, sound })
    }

    async fn take(&self, count: usize) -> Result<Vec<Heard>, Failure> {
        let mut all = Vec::new();
        for _ in 0..count {
            all.push(self.piece().await?);
        }
        Ok(all)
    }

    fn frame(&self) -> usize {
        2 * self.format.channels as usize
    }

    /// The samples of one channel in this piece.
    fn length(&self, heard: &Heard) -> u64 {
        (heard.sound.samples.len() / self.frame()) as u64
    }

    fn time_ns(&self, samples: u64) -> i64 {
        i64::try_from(samples).unwrap_or(i64::MAX / SECOND_NS) * SECOND_NS
            / i64::from(self.format.rate)
    }
}

async fn says(subject: Subject) -> Outcome {
    Room::new(subject).await.map(drop)
}

async fn pieces(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let mut next = 0;
    let mut sequence = 0;
    for heard in room.take(20).await? {
        let bytes = heard.sound.samples.len();
        ensure(
            bytes.is_multiple_of(room.frame()),
            format!("a piece of {bytes} bytes ends within a sample"),
        )?;
        let ms = room.time_ns(room.length(&heard)) / 1_000_000;
        ensure((10..=100).contains(&ms), format!("a piece is {ms} ms long"))?;
        ensure(
            heard.sound.position >= next && heard.event.sequence > sequence,
            format!(
                "after {next} comes a piece at {} with the number {}",
                heard.sound.position, heard.event.sequence
            ),
        )?;
        next = heard.sound.position + room.length(&heard);
        sequence = heard.event.sequence;
    }
    Ok(())
}

async fn positions(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let frame = room.frame();
    // Where in the file the position 0 is, by the first piece that holds a sample of it.
    let mut from: Option<i64> = None;
    let mut looked = 0;
    for heard in room.take(40).await? {
        for (at, samples) in heard.sound.samples.chunks_exact(frame).enumerate() {
            let position = i64::try_from(heard.sound.position)? + i64::try_from(at)?;
            let level = i16::from_le_bytes([samples[0], samples[1]]);
            if level == 0 {
                continue;
            }
            let in_file = i64::from(level - 1) / i64::from(room.format.channels);
            let begins = *from.get_or_insert(position - in_file);
            ensure(
                position - in_file == begins && begins >= 0,
                format!(
                    "the sample {in_file} of the sound is at {position}, the first at {begins}"
                ),
            )?;
            looked += 1;
        }
    }
    let there = room.sound.len() / frame;
    ensure(
        looked >= there / 2,
        format!("of {there} samples {looked} were heard"),
    )
}

async fn times(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let all = room.take(20).await?;
    let now = now_ns();
    let Some(first) = all.first() else {
        return Ok(());
    };
    for heard in &all {
        let since = heard.event.happened_ns - first.event.happened_ns;
        let wanted = room.time_ns(heard.sound.position - first.sound.position);
        ensure(
            (since - wanted).abs() <= JITTER_NS,
            format!("a piece {wanted} ns after the first was heard {since} ns after it"),
        )?;
    }
    if let Some(last) = all.last() {
        let end = last.event.happened_ns + room.time_ns(room.length(last));
        ensure(
            end <= now + JITTER_NS,
            "a piece was sent before it was over",
        )?;
        ensure(
            now - end < SECOND_NS,
            format!("the last piece was over {} ns ago", now - end),
        )?;
    }
    Ok(())
}

async fn halted(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let before = room.piece().await?;
    room.played
        .tell_halt(halt_to_plugin::Message::Halt(Halt { epoch: 7 }));
    room.played.halt_done(7).await?;
    // Those that were on their way are within a second.
    let mut last = before.sound.position;
    while last < before.sound.position + u64::from(room.format.rate) {
        last = room.piece().await?.sound.position;
    }
    Ok(())
}

async fn no_action(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let played = &room.played;
    played.act(played.action(&room.device, "open", &(), "a", 1));
    let end = played.end_of("a", 1).await?.unwrap_or_default();
    ensure(
        end.outcome() == Ended::Failed && end.reason() == EndReason::Invalid,
        format!("it ended {:?}, {:?}", end.outcome(), end.reason()),
    )
}
