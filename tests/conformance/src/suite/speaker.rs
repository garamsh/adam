//! The suite of the kind `speaker`: the program under test is a connection to a loudspeaker.
//!
//! What is heard has to be in the file `heard` in the check's folder: the samples of every `play` as they
//! were sent, one play after another, without the silence between.

use std::io;

use adam_contract::core::v1beta1::{Device, End, EndReason, Outcome as Ended, Piece};
use adam_contract::plugin::v1beta1::{
    CancelSending, CutOff, Halt, Release, action_report::Report, core_to_plugin, halt_to_plugin,
};
use adam_contract::speaker::v1alpha1::{
    Format, Play, PlayFailure, PlayFailureReason, Sound, Values,
};
use prost::Message;

use crate::suite::bench::{Bench, Played};
use crate::suite::connection::{self, Trace};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

const HEARD: &str = "heard";

/// A tenth of a second of a sound that is its own.
#[derive(Clone, Copy)]
struct Tone;

impl Tone {
    fn level(name: &str) -> i16 {
        match name {
            "honest" => 1111,
            "bad" => 2222,
            _ => 3333,
        }
    }
}

impl Trace for Tone {
    const KIND: &'static str = "speaker";
    const ACTION: &'static str = "play";

    fn arguments(self, _: &Bench, device: &Device, _: &str) -> Vec<u8> {
        let format = format_of(device).unwrap_or_default();
        play(format).encode_to_vec()
    }

    fn pieces(self, device: &Device, name: &str) -> Vec<Piece> {
        let format = format_of(device).unwrap_or_default();
        let samples = u64::from(format.rate / 10);
        vec![piece(format, 0, samples, Self::level(name), true)]
    }

    fn is_there(self, bench: &Bench, name: &str) -> io::Result<bool> {
        let heard = bench.work.read(HEARD)?.unwrap_or_default();
        let level = Self::level(name).to_le_bytes();
        Ok(heard.as_chunks::<2>().0.contains(&level))
    }
}

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = connection::checks(Tone);
    checks.extend([
        Check::new("it says which formats it plays and how far ahead", says),
        Check::new("what was sent is heard, and the end says how much", whole),
        Check::new(
            "an output that ends with an empty piece is done",
            ends_empty,
        ),
        Check::new("without sound it is silent and waits", waits),
        Check::new("one play is heard after another", in_turn),
        Check::new("a cancel stops the sound where it is", |s| {
            stopped(s, Stop::Cancel)
        }),
        Check::new("a cut stops the sound before the pieces that wait", |s| {
            stopped(s, Stop::CutOff)
        }),
        Check::new("a cut that comes before its play stops it", early_cut),
        Check::new("a halt stops every play", |s| stopped(s, Stop::Halt)),
        Check::new("a play whose brain is gone ends where it is", sender_gone),
        Check::new(
            "every play ends where it is when the speaker goes to another brain",
            handed_over,
        ),
        Check::new("it is silent when the core is gone", core_gone),
        Check::new(
            "a piece with another number of samples ends the play",
            wrong_samples,
        ),
        Check::new("a piece out of its place ends the play", out_of_place),
        Check::new("a format that it does not play is a failure", no_format),
    ]);
    checks
}

fn format_of(device: &Device) -> Result<Format, Failure> {
    let values = Values::decode(device.values.clone())?;
    let first = values.formats.first().copied();
    first.ok_or_else(|| Failure("it names no format".to_owned()))
}

fn play(format: Format) -> Play {
    Play {
        format: Some(format),
    }
}

fn samples(format: Format, count: u64, level: i16) -> Vec<u8> {
    let all = usize::try_from(count).unwrap_or(0) * format.channels as usize;
    level.to_le_bytes().repeat(all)
}

fn piece(format: Format, from: u64, to: u64, level: i16, last: bool) -> Piece {
    let sound = Sound {
        samples: samples(format, to - from, level).into(),
    };
    Piece {
        position: from,
        next_position: to,
        data: sound.encode_to_vec().into(),
        last,
    }
}

/// A speaker with nothing to play.
struct Room {
    bench: Bench,
    played: Played,
    device: Device,
    format: Format,
}

impl Room {
    async fn new(subject: Subject) -> Result<Self, Failure> {
        let mut bench = Bench::new(subject).await?;
        let played = bench.connect(Vec::new()).await?;
        let device = played.device(Tone::KIND)?;
        let format = format_of(&device)?;
        Ok(Self {
            bench,
            played,
            device,
            format,
        })
    }

    /// So many thousandths of a second, in samples.
    fn time(&self, ms: u64) -> u64 {
        u64::from(self.format.rate) * ms / 1000
    }

    fn open(&self, key: &str) {
        let play = play(self.format);
        let act = self
            .played
            .action(&self.device, Tone::ACTION, &play, key, 1);
        self.played.act(act);
    }

    fn send(&self, key: &str, from: u64, to: u64, level: i16, last: bool) {
        let piece = piece(self.format, from, to, level, last);
        self.played.piece(key, 1, piece);
    }

    async fn end(&self, key: &str) -> Result<End, Failure> {
        let end = self.played.end_of(key, 1).await?;
        end.ok_or_else(|| Failure(format!("{key} was reported as not started")))
    }

    fn cuts(&self, key: &str) {
        let cut = CutOff {
            unit: self.played.unit.unit.clone(),
            repeat_key: key.to_owned(),
            sending: 1,
        };
        self.played.tell_halt(halt_to_plugin::Message::CutOff(cut));
    }

    /// Waits until some of it is heard.
    async fn begins(&self, key: &str) -> Result<u64, Failure> {
        let what = "that some of it is heard";
        self.played
            .report_of(key, 1, what, |report| match report {
                Report::Reached(reached) if reached.position > 0 => Some(reached.position),
                _ => None,
            })
            .await
    }

    fn heard(&self) -> Result<Vec<u8>, Failure> {
        Ok(self.bench.work.read(HEARD)?.unwrap_or_default())
    }

    /// Exactly this was heard.
    fn hears(&self, wanted: &[(u64, i16)]) -> Outcome {
        let wanted: Vec<u8> = wanted
            .iter()
            .flat_map(|&(count, level)| samples(self.format, count, level))
            .collect();
        let heard = self.heard()?;
        let same = heard.iter().zip(&wanted).take_while(|(a, b)| a == b);
        let same = same.count();
        ensure(
            heard == wanted,
            format!(
                "of {} bytes it was to play, {} are heard, the first {same} of them right",
                wanted.len(),
                heard.len()
            ),
        )
    }
}

fn ends(end: &End, outcome: Ended, reason: EndReason, position: u64) -> Outcome {
    ensure(
        end.outcome() == outcome && end.reason() == reason && end.position == Some(position),
        format!(
            "it ended {:?}, {:?}, at {:?} and not at {position}: {}",
            end.outcome(),
            end.reason(),
            end.position,
            end.message
        ),
    )
}

async fn says(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let values = Values::decode(room.device.values.clone())?;
    for format in &values.formats {
        ensure(
            (1000..=384_000).contains(&format.rate) && (1..=8).contains(&format.channels),
            format!("{format:?} is no format"),
        )?;
    }
    let offers = &room.played.unit.devices;
    let offer = offers.iter().find(|offer| offer.name == room.device.name);
    let limits = offer
        .and_then(|offer| offer.limits.clone())
        .unwrap_or_default();
    ensure(limits.max_ahead > 0, "it takes no sound ahead")
}

async fn whole(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let (a, b, c) = (room.time(100), room.time(250), room.time(400));
    room.open("a");
    room.send("a", 0, a, 10, false);
    room.send("a", a, b, 20, false);
    room.send("a", b, c, 30, true);
    let end = room.end("a").await?;
    ends(&end, Ended::Done, EndReason::Unspecified, c)?;
    room.hears(&[(a, 10), (b - a, 20), (c - b, 30)])?;
    tells_in_order(&room, "a", c)
}

/// Every position that was told is higher than the one before, and none is beyond what was sent.
fn tells_in_order(room: &Room, key: &str, sent: u64) -> Outcome {
    let told: Vec<u64> = connection::reports(&room.played, key)
        .into_iter()
        .filter_map(|report| match report {
            Report::Reached(reached) => Some(reached.position),
            _ => None,
        })
        .collect();
    ensure(
        told.is_sorted() && told.iter().all(|&position| position <= sent),
        format!("of {sent} it told {told:?}"),
    )
}

async fn ends_empty(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let all = room.time(100);
    room.open("a");
    room.send("a", 0, all, 10, false);
    let last = Piece {
        position: all,
        next_position: all,
        last: true,
        ..Piece::default()
    };
    room.played.piece("a", 1, last);
    let end = room.end("a").await?;
    ends(&end, Ended::Done, EndReason::Unspecified, all)?;
    room.hears(&[(all, 10)])
}

async fn waits(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let half = room.time(100);
    room.open("a");
    room.send("a", 0, half, 10, false);
    // It has nothing more to play when it has told all of it.
    room.played
        .report_of("a", 1, "that all of it is heard", |report| match report {
            Report::Reached(reached) if reached.position == half => Some(()),
            _ => None,
        })
        .await?;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    ensure(
        !connection::reports(&room.played, "a")
            .iter()
            .any(|report| matches!(report, Report::Ended(_))),
        "it ended while it waited for sound",
    )?;
    room.send("a", half, 2 * half, 20, true);
    let end = room.end("a").await?;
    ends(&end, Ended::Done, EndReason::Unspecified, 2 * half)?;
    room.hears(&[(half, 10), (half, 20)])
}

async fn in_turn(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let long = room.time(200);
    room.open("a");
    room.open("b");
    // The sound of the second is there first.
    room.send("b", 0, long, 20, true);
    room.played.act(
        room.played
            .action(&room.device, "nothing", &(), "between", 1),
    );
    room.end("between").await?;
    room.send("a", 0, long, 10, true);
    ends(
        &room.end("a").await?,
        Ended::Done,
        EndReason::Unspecified,
        long,
    )?;
    ends(
        &room.end("b").await?,
        Ended::Done,
        EndReason::Unspecified,
        long,
    )?;
    room.hears(&[(long, 10), (long, 20)])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Cancel,
    CutOff,
    Halt,
}

async fn stopped(subject: Subject, how: Stop) -> Outcome {
    let room = Room::new(subject).await?;
    let long = room.time(1500);
    room.open("a");
    room.open("b");
    room.send("a", 0, long, 10, true);
    room.send("b", 0, long, 20, true);
    room.begins("a").await?;
    let unit = room.played.unit.unit.clone();
    let cancel = core_to_plugin::Message::CancelSending(CancelSending {
        unit: unit.clone(),
        repeat_key: "a".to_owned(),
        sending: 1,
        halt: false,
    });
    match how {
        Stop::Cancel => room.played.tell(cancel),
        Stop::CutOff => room.cuts("a"),
        Stop::Halt => {
            room.played
                .tell_halt(halt_to_plugin::Message::Halt(Halt { epoch: 7 }));
            room.played.halt_done(7).await?;
        }
    }
    let end = room.end("a").await?;
    if how == Stop::CutOff {
        // What follows on the main socket finds the play over.
        room.played
            .tell(core_to_plugin::Message::CancelSending(CancelSending {
                unit: room.played.unit.unit.clone(),
                repeat_key: "a".to_owned(),
                sending: 1,
                halt: false,
            }));
    }
    let position = end.position.unwrap_or_default();
    ensure(
        position > 0 && position < long,
        format!("of {long} samples {position} were heard"),
    )?;
    if how == Stop::Halt {
        ends(&end, Ended::Cancelled, EndReason::Halt, position)?;
        let other = room.end("b").await?;
        ends(&other, Ended::Cancelled, EndReason::Halt, 0)?;
        return room.hears(&[(position, 10)]);
    }
    ends(&end, Ended::Cancelled, EndReason::Cancel, position)?;
    let other = room.end("b").await?;
    ends(&other, Ended::Done, EndReason::Unspecified, long)?;
    let again = connection::reports(&room.played, "a");
    ensure(
        !again
            .iter()
            .any(|report| matches!(report, Report::Ended(_))),
        "it ended twice",
    )?;
    room.hears(&[(position, 10), (long, 20)])
}

/// The halt socket does not wait for the main one, so a cut-off can overtake the play that it stops.
async fn early_cut(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let short = room.time(50);
    room.cuts("a");
    // Cuts and actions come on two sockets, in no order between them. The cut is on the one that the next word
    // is on, so the answer to that word, a release of no device, says that the cut was heard.
    room.played
        .tell_halt(halt_to_plugin::Message::Release(Release {
            device_numbers: Vec::new(),
            epoch: 1,
            handed_over: false,
        }));
    room.played.halt_done(1).await?;
    room.open("a");
    let end = room.end("a").await?;
    ends(&end, Ended::Cancelled, EndReason::Cancel, 0)?;
    // The next is heard, and what still comes of that one is not.
    room.send("a", 0, short, 10, true);
    room.open("b");
    room.send("b", 0, short, 20, true);
    let next = room.end("b").await?;
    ends(&next, Ended::Done, EndReason::Unspecified, short)?;
    room.hears(&[(short, 20)])
}

async fn sender_gone(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let long = room.time(1500);
    room.open("a");
    room.open("b");
    room.send("a", 0, long, 10, true);
    room.send("b", 0, long, 20, false);
    room.begins("a").await?;
    room.played
        .tell_halt(halt_to_plugin::Message::Release(Release {
            device_numbers: vec![room.device.number],
            epoch: 7,
            handed_over: false,
        }));
    let gone = room.end("b").await?;
    ends(&gone, Ended::Cancelled, EndReason::SenderGone, 0)?;
    // The other had come whole.
    let whole = room.end("a").await?;
    ends(&whole, Ended::Done, EndReason::Unspecified, long)?;
    room.hears(&[(long, 10)])
}

async fn handed_over(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let long = room.time(1500);
    room.open("a");
    room.open("b");
    room.send("a", 0, long, 10, true);
    room.send("b", 0, long, 20, false);
    room.begins("a").await?;
    room.played
        .tell_halt(halt_to_plugin::Message::Release(Release {
            device_numbers: vec![room.device.number],
            epoch: 7,
            handed_over: true,
        }));
    // Though it had come whole.
    let end = room.end("a").await?;
    let position = end.position.unwrap_or_default();
    ensure(
        position > 0 && position < long,
        format!("of {long} samples {position} were heard"),
    )?;
    ends(&end, Ended::Cancelled, EndReason::SenderGone, position)?;
    let other = room.end("b").await?;
    ends(&other, Ended::Cancelled, EndReason::SenderGone, 0)?;
    room.hears(&[(position, 10)])
}

async fn core_gone(subject: Subject) -> Outcome {
    let mut room = Room::new(subject).await?;
    let long = room.time(1500);
    room.open("a");
    room.send("a", 0, long, 10, true);
    room.begins("a").await?;
    room.played.hang_up()?;
    room.bench.ended().await?;
    let heard = room.heard()?.len();
    ensure(
        heard < samples(room.format, long, 10).len(),
        "it played on after the core was gone",
    )
}

async fn wrong_samples(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let short = room.time(50);
    room.open("a");
    let mut wrong = piece(room.format, 0, short, 10, true);
    wrong.next_position += 1;
    room.played.piece("a", 1, wrong);
    let end = room.end("a").await?;
    ends(&end, Ended::Failed, EndReason::Invalid, 0)?;
    room.hears(&[])
}

async fn out_of_place(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let short = room.time(50);
    room.open("a");
    room.send("a", 0, short, 10, false);
    room.send("a", short + 1, 2 * short, 10, true);
    let end = room.end("a").await?;
    let position = end.position.unwrap_or_default();
    ends(&end, Ended::Failed, EndReason::Invalid, position)?;
    ensure(position <= short, format!("{position} samples were heard"))?;
    room.hears(&[(position, 10)])
}

async fn no_format(subject: Subject) -> Outcome {
    let room = Room::new(subject).await?;
    let values = Values::decode(room.device.values.clone())?;
    let odd = (1000..)
        .map(|rate| Format { rate, channels: 1 })
        .find(|format| !values.formats.contains(format))
        .unwrap_or_default();
    let played = &room.played;
    played.act(played.action(&room.device, Tone::ACTION, &play(odd), "a", 1));
    let end = room.end("a").await?;
    ends(&end, Ended::Failed, EndReason::Kind, 0)?;
    let reason = PlayFailure::decode(end.detail)?.reason();
    ensure(
        reason == PlayFailureReason::Format,
        format!("the reason is {reason:?}"),
    )
}
