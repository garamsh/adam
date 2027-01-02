//! How long to wait before a failed request is asked again. It keeps no time: whoever waits does.

use std::time::Duration;

use super::FailureKind;

const FIRST: Duration = Duration::from_millis(500);
const LONGEST: Duration = Duration::from_secs(60);
const PATIENT_TRIES: u32 = 10;
const PATIENT: Duration = Duration::from_secs(5 * 60);
const UNREADABLE_LIMIT: u32 = 3;
/// About eight hours of patient tries: a request is not asked for ever.
const GIVE_UP: u32 = 100;

/// The tries of one request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Retries {
    tries: u32,
    unreadable: u32,
}

impl Retries {
    /// Counts a failed try and says how long to wait before the next, or nothing when asking again
    /// does not help. `jitter`, from 0 to 1, takes up to half of a wait away, so that many brains
    /// do not ask at once.
    pub fn failed(&mut self, kind: FailureKind, jitter: f64) -> Option<Duration> {
        let named = match kind {
            FailureKind::Retry { after } => after,
            FailureKind::Unreadable => {
                self.unreadable += 1;
                if self.unreadable >= UNREADABLE_LIMIT {
                    return None;
                }
                None
            }
            _ => return None,
        };
        self.tries = self.tries.saturating_add(1);
        if self.tries >= GIVE_UP {
            return None;
        }
        if self.tries >= PATIENT_TRIES {
            return Some(PATIENT);
        }
        // A named wait is not followed past the patient one.
        Some(named.map(|wait| wait.min(PATIENT)).unwrap_or_else(|| {
            let full = LONGEST.min(FIRST * (1 << (self.tries - 1)));
            full - (full / 2).mul_f64(jitter.clamp(0.0, 1.0))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGAIN: FailureKind = FailureKind::Retry { after: None };

    #[test]
    fn waits_double_to_a_minute_and_then_grow_patient() {
        let mut retries = Retries::default();
        let waits: Vec<_> = (0..10)
            .filter_map(|_| retries.failed(AGAIN, 0.0))
            .map(|wait| wait.as_millis())
            .collect();
        assert_eq!(
            waits,
            [
                500, 1000, 2000, 4000, 8000, 16000, 32000, 60000, 60000, 300_000
            ]
        );
    }

    #[test]
    fn a_named_wait_is_cut_to_five_minutes() {
        let day = Duration::from_secs(86_400);
        let wait = Retries::default().failed(FailureKind::Retry { after: Some(day) }, 0.0);
        assert_eq!(wait, Some(PATIENT));
    }

    #[test]
    fn a_request_is_not_asked_for_ever() {
        let mut retries = Retries::default();
        let waits = std::iter::from_fn(|| retries.failed(AGAIN, 0.0));
        assert_eq!(waits.take(1000).count(), 99);
    }

    #[test]
    fn the_time_the_api_named_wins_and_jitter_takes_up_to_half() {
        let named = FailureKind::Retry {
            after: Some(Duration::from_secs(7)),
        };
        assert_eq!(
            Retries::default().failed(named, 1.0),
            Some(Duration::from_secs(7))
        );
        assert_eq!(
            Retries::default().failed(AGAIN, 1.0),
            Some(Duration::from_millis(250))
        );
    }

    #[test]
    fn the_third_unreadable_answer_and_a_refusal_are_not_asked_again() {
        let mut retries = Retries::default();
        assert!(retries.failed(FailureKind::Unreadable, 0.0).is_some());
        assert!(retries.failed(AGAIN, 0.0).is_some());
        assert!(retries.failed(FailureKind::Unreadable, 0.0).is_some());
        assert_eq!(retries.failed(FailureKind::Unreadable, 0.0), None);
        assert_eq!(Retries::default().failed(FailureKind::Rejected, 0.0), None);
    }
}
