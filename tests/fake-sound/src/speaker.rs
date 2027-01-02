//! What the fake speaker lets be heard: one output after another, at the pace of a real one.

use std::collections::VecDeque;

use crate::{FRAME, RATE, nanoseconds, samples};

/// Most samples that it takes ahead: two seconds.
pub const MAX_AHEAD: u64 = 2 * RATE;
/// It tells how far it got this often, in samples.
const TELLS_EVERY: u64 = RATE / 20;

/// Which output, as the core names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// The key of the action.
    pub repeat_key: String,
    /// Which sending of it.
    pub sending: u32,
}

/// What is to be told of an output.
#[derive(Debug, PartialEq, Eq)]
pub enum Told {
    /// It was heard to here.
    Reached(Output, u64),
    /// It was heard to its end, which is here.
    Done(Output, u64),
}

/// What came of a look at the clock.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Played {
    /// What was heard since the look before.
    pub samples: Vec<u8>,
    /// When sound began after silence, on the body's clock.
    pub began_ns: Option<i64>,
    /// What to tell.
    pub told: Vec<Told>,
}

#[derive(Debug)]
struct Playing {
    output: Output,
    /// What has come and is not heard yet.
    waits: VecDeque<u8>,
    heard: u64,
    told: u64,
    whole: bool,
}

/// A speaker.
#[derive(Debug, Default)]
pub struct Speaker {
    outputs: VecDeque<Playing>,
    /// Until when the sound goes that was heard last. None in silence.
    until_ns: Option<i64>,
}

impl Speaker {
    /// Opens an output behind the others.
    pub fn open(&mut self, output: Output) {
        self.outputs.push_back(Playing {
            output,
            waits: VecDeque::new(),
            heard: 0,
            told: 0,
            whole: false,
        });
    }

    /// Takes a piece. Of an output that is over nothing is taken.
    pub fn take(&mut self, output: &Output, samples: &[u8], last: bool) {
        if let Some(playing) = self.outputs.iter_mut().find(|p| p.output == *output) {
            playing.waits.extend(samples);
            playing.whole = last;
        }
    }

    /// Drops what of an output was not heard, and says how much was. None when it is over already.
    pub fn stop(&mut self, output: &Output) -> Option<u64> {
        let at = self.outputs.iter().position(|p| p.output == *output)?;
        self.outputs.remove(at).map(|playing| playing.heard)
    }

    /// Lets be heard what the time until now has room for.
    pub fn play(&mut self, now_ns: i64) -> Played {
        let mut played = Played::default();
        while let Some(playing) = self.outputs.front_mut() {
            let dry = playing.waits.is_empty();
            if !dry && self.until_ns.is_none() {
                self.until_ns = Some(now_ns);
                played.began_ns = Some(now_ns);
            }
            let until_ns = self.until_ns.unwrap_or(now_ns);
            let there = (playing.waits.len() / FRAME) as u64;
            let count = samples(now_ns - until_ns).min(there);
            played
                .samples
                .extend(playing.waits.drain(..count as usize * FRAME));
            playing.heard += count;
            self.until_ns = self.until_ns.map(|until| until + nanoseconds(count));
            if !playing.waits.is_empty() {
                if playing.heard - playing.told >= TELLS_EVERY {
                    playing.told = playing.heard;
                    let output = playing.output.clone();
                    played.told.push(Told::Reached(output, playing.heard));
                }
                return played;
            }
            if !playing.whole {
                if playing.heard > playing.told {
                    playing.told = playing.heard;
                    let output = playing.output.clone();
                    played.told.push(Told::Reached(output, playing.heard));
                }
                break;
            }
            if let Some(over) = self.outputs.pop_front() {
                played.told.push(Told::Done(over.output, over.heard));
            }
        }
        // Nothing waits, so what comes next begins when it comes.
        self.until_ns = None;
        played
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    fn output(repeat_key: &str) -> Output {
        Output {
            repeat_key: repeat_key.to_owned(),
            sending: 1,
        }
    }

    fn sound(value: i16, samples: usize) -> Vec<u8> {
        value.to_le_bytes().repeat(samples)
    }

    #[test]
    fn sound_is_heard_at_its_real_pace() {
        let mut speaker = Speaker::default();
        speaker.open(output("a"));
        speaker.take(&output("a"), &sound(3, 24_000), false);
        assert_eq!(speaker.play(0).began_ns, Some(0));
        let mut heard = Vec::new();
        for now in 1..=100 {
            let played = speaker.play(now * 7 * MS);
            assert_eq!(played.began_ns, None);
            heard.extend(played.samples);
        }
        assert_eq!(heard, sound(3, 16_800), "700 ms at 24 kHz");
    }

    #[test]
    fn it_tells_how_far_it_got_and_the_end_with_all_that_was_heard() {
        let mut speaker = Speaker::default();
        speaker.open(output("a"));
        speaker.take(&output("a"), &sound(3, 2400), true);
        speaker.play(0);
        let told: Vec<_> = (1..=20)
            .flat_map(|now| speaker.play(now * 10 * MS).told)
            .collect();
        assert_eq!(
            told,
            [
                Told::Reached(output("a"), 1200),
                Told::Done(output("a"), 2400)
            ]
        );
    }

    #[test]
    fn a_stop_drops_the_rest_and_says_what_was_heard() {
        let mut speaker = Speaker::default();
        speaker.open(output("a"));
        speaker.take(&output("a"), &sound(3, 24_000), true);
        speaker.play(0);
        let heard = speaker.play(30 * MS).samples;
        assert_eq!(speaker.stop(&output("a")), Some(heard.len() as u64 / 2));
        speaker.take(&output("a"), &sound(3, 2400), true);
        assert_eq!(speaker.play(60 * MS), Played::default());
        assert_eq!(speaker.stop(&output("a")), None);
    }

    #[test]
    fn an_output_waits_behind_the_one_before_it() {
        let mut speaker = Speaker::default();
        for (key, value) in [("a", 3), ("b", 4)] {
            speaker.open(output(key));
            speaker.take(&output(key), &sound(value, 240), true);
        }
        speaker.play(0);
        let played = speaker.play(15 * MS);
        assert_eq!(played.samples, [sound(3, 240), sound(4, 120)].concat());
        assert_eq!(played.told, [Told::Done(output("a"), 240)]);
    }

    #[test]
    fn silence_between_two_pieces_moves_nothing_and_is_not_caught_up() {
        let mut speaker = Speaker::default();
        speaker.open(output("a"));
        speaker.take(&output("a"), &sound(3, 240), false);
        speaker.play(0);
        let played = speaker.play(20 * MS);
        assert_eq!(played.told, [Told::Reached(output("a"), 240)]);
        assert_eq!(speaker.play(500 * MS), Played::default());
        speaker.take(&output("a"), &sound(3, 2400), true);
        assert_eq!(speaker.play(510 * MS).began_ns, Some(510 * MS));
        assert_eq!(speaker.play(520 * MS).samples, sound(3, 240));
    }

    #[test]
    fn an_empty_last_piece_ends_an_output() {
        let mut speaker = Speaker::default();
        speaker.open(output("a"));
        speaker.take(&output("a"), &[], true);
        assert_eq!(speaker.play(0).told, [Told::Done(output("a"), 0)]);
    }
}
