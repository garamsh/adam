//! What the fake microphone hears: two recordings with silence around them. The second starts a set
//! time after the speaker gave the first sound of the answer.

use std::time::Duration;

use crate::{FRAME, RATE, nanoseconds, samples};

/// Shortest and longest piece of a microphone, in samples.
const SHORTEST: u64 = RATE / 100;
const LONGEST: u64 = RATE / 10;

/// A piece of what was heard.
#[derive(Debug, PartialEq, Eq)]
pub struct Heard {
    /// Where it begins, in samples since the start.
    pub position: u64,
    /// When its first sample was heard, on the body's clock.
    pub happened_ns: i64,
    /// Its samples.
    pub samples: Vec<u8>,
}

/// A microphone that hears since a moment.
#[derive(Debug)]
pub struct Microphone {
    first: Vec<u8>,
    second: Vec<u8>,
    second_after: Duration,
    /// Where the second recording begins, once the answer is heard.
    second_from: Option<u64>,
    since_ns: i64,
    sent: u64,
}

impl Microphone {
    /// It hears `first` from `since_ns` on.
    pub fn new(first: Vec<u8>, second: Vec<u8>, second_after: Duration, since_ns: i64) -> Self {
        Self {
            first,
            second,
            second_after,
            second_from: None,
            since_ns,
            sent: 0,
        }
    }

    /// The speaker began to be heard at this time. Only the first call counts: one answer is spoken
    /// into.
    pub fn answered(&mut self, at_ns: i64) {
        if self.second_from.is_none() {
            let after = self.second_after.as_nanos() as i64;
            let from = samples(at_ns + after - self.since_ns);
            // The two do not overlap, and what was sent stays as it was.
            let free = self.sent.max((self.first.len() / FRAME) as u64);
            self.second_from = Some(from.max(free));
        }
    }

    /// What was heard since the piece before, once that is long enough for a piece.
    pub fn hear(&mut self, now_ns: i64) -> Option<Heard> {
        let count = (samples(now_ns - self.since_ns).saturating_sub(self.sent)).min(LONGEST);
        if count < SHORTEST {
            return None;
        }
        let position = self.sent;
        self.sent += count;
        Some(Heard {
            position,
            happened_ns: self.since_ns + nanoseconds(position),
            samples: (position..self.sent)
                .flat_map(|at| self.sample(at))
                .collect(),
        })
    }

    fn sample(&self, at: u64) -> [u8; FRAME] {
        let (sound, from) = match self.second_from {
            Some(from) if at >= from => (&self.second, from),
            _ => (&self.first, 0),
        };
        let begin = (at - from) as usize * FRAME;
        match sound.get(begin..begin + FRAME) {
            Some(&[low, high]) => [low, high],
            _ => [0; FRAME],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    fn sound(value: i16, samples: usize) -> Vec<u8> {
        value.to_le_bytes().repeat(samples)
    }

    /// All that it hears until this time, and the pieces.
    fn hears(microphone: &mut Microphone, from_ns: i64, until_ns: i64) -> Vec<Heard> {
        (from_ns..=until_ns)
            .step_by(20 * MS as usize)
            .filter_map(|now| microphone.hear(now))
            .collect()
    }

    fn values(pieces: &[Heard]) -> Vec<i16> {
        let bytes: Vec<u8> = pieces.iter().flat_map(|p| p.samples.clone()).collect();
        bytes
            .as_chunks::<FRAME>()
            .0
            .iter()
            .map(|&sample| i16::from_le_bytes(sample))
            .collect()
    }

    #[test]
    fn the_first_recording_is_heard_at_its_real_pace_and_silence_after_it() {
        let mut microphone = Microphone::new(sound(7, 1200), sound(9, 1200), Duration::ZERO, 5);
        let pieces = hears(&mut microphone, 5, 5 + 100 * MS);
        let heard = values(&pieces);
        assert_eq!(heard.len(), 2400);
        assert!(heard[..1200].iter().all(|&value| value == 7));
        assert!(heard[1200..].iter().all(|&value| value == 0));
    }

    #[test]
    fn a_piece_says_where_and_when_it_was_heard() {
        let mut microphone = Microphone::new(Vec::new(), Vec::new(), Duration::ZERO, 5);
        let pieces = hears(&mut microphone, 5, 5 + 60 * MS);
        let places: Vec<_> = pieces.iter().map(|p| (p.position, p.happened_ns)).collect();
        assert_eq!(places, [(0, 5), (480, 5 + 20 * MS), (960, 5 + 40 * MS)]);
    }

    #[test]
    fn a_late_look_gives_pieces_that_are_not_too_long() {
        let mut microphone = Microphone::new(Vec::new(), Vec::new(), Duration::ZERO, 0);
        let lengths: Vec<_> = std::iter::from_fn(|| microphone.hear(250 * MS))
            .map(|piece| piece.samples.len() / FRAME)
            .collect();
        assert_eq!(lengths, [2400, 2400, 1200]);
    }

    #[test]
    fn the_second_recording_starts_the_set_time_after_the_answer_does() {
        let after = Duration::from_millis(50);
        let mut microphone = Microphone::new(sound(7, 480), sound(9, 240), after, 0);
        let mut pieces = hears(&mut microphone, 0, 100 * MS);
        microphone.answered(110 * MS);
        // Another answer does not start it again.
        pieces.extend(hears(&mut microphone, 120 * MS, 180 * MS));
        microphone.answered(180 * MS);
        pieces.extend(hears(&mut microphone, 200 * MS, 400 * MS));
        let heard = values(&pieces);
        let second: Vec<_> = (0..heard.len()).filter(|&at| heard[at] == 9).collect();
        assert_eq!(second.first(), Some(&3840), "160 ms are 3840 samples");
        assert_eq!(second.len(), 240);
    }

    #[test]
    fn without_an_answer_the_second_recording_is_not_heard() {
        let mut microphone = Microphone::new(sound(7, 480), sound(9, 480), Duration::ZERO, 0);
        let heard = values(&hears(&mut microphone, 0, 1000 * MS));
        assert!(heard.contains(&7));
        assert!(!heard.contains(&9));
    }

    #[test]
    fn an_answer_that_comes_early_does_not_cut_the_first_recording() {
        let mut microphone = Microphone::new(sound(7, 2400), sound(9, 240), Duration::ZERO, 0);
        microphone.answered(10 * MS);
        let heard = values(&hears(&mut microphone, 0, 200 * MS));
        assert_eq!(heard.iter().filter(|&&value| value == 7).count(), 2400);
        assert_eq!(heard.iter().filter(|&&value| value == 9).count(), 240);
    }
}
