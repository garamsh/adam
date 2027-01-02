//! A time within one session with the core.

use std::time::Duration;

/// A time on the body's clock. It means nothing after the session it was heard in, so it is not
/// written to a disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Moment(i64);

impl Moment {
    pub(crate) fn of(ns: i64) -> Self {
        Self(ns)
    }

    pub(crate) fn ns(self) -> i64 {
        self.0
    }

    /// The moment this long after this one.
    #[must_use]
    pub fn after(self, time: Duration) -> Self {
        let ns = i64::try_from(time.as_nanos()).unwrap_or(i64::MAX);
        Self(self.0.saturating_add(ns))
    }

    /// How long after `earlier` this is; nothing when it is not after it.
    pub fn since(self, earlier: Self) -> Duration {
        let ns = self.0.saturating_sub(earlier.0);
        Duration::from_nanos(ns.try_into().unwrap_or(0))
    }
}
