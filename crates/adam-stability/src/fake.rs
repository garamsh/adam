//! The server of the fake model. What it answers is `model::reply`; the wire form it speaks is that
//! of the brain's provider, which the brain plugin chooses, so it is not written yet.

use crate::model::{Call, Outcome};
use crate::needs::Missing;

/// What the fake model lacks.
pub const MISSING: [&str; 1] =
    ["the fake model's server: it speaks the wire form of the brain's provider, which #5 chooses"];

/// A way the model's API fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiFailure {
    /// It answers with this HTTP status.
    Status(u16),
    /// The stream of an answer is cut in the middle, after a tool call began.
    CutStream,
    /// It gives no answer.
    Silence,
}

/// The fake model of one run.
#[derive(Debug)]
pub struct FakeModel {
    address: String,
    requests: Vec<String>,
    failing: Option<ApiFailure>,
    exchanges: Vec<(Call, Option<Outcome>)>,
    failed: usize,
}

impl FakeModel {
    /// Starts a server of its own.
    pub fn start() -> Result<FakeModel, Missing> {
        Err(Missing(MISSING.map(str::to_owned).to_vec()))
    }

    /// The host and port the brain is to reach.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The requests it was sent, in order, without what differs between two runs.
    pub fn requests(&self) -> &[String] {
        &self.requests
    }

    /// Every call it asked for, with what a later request said came of it.
    pub fn exchanges(&self) -> &[(Call, Option<Outcome>)] {
        &self.exchanges
    }

    /// How many requests it answered with a failure.
    pub fn failed_requests(&self) -> usize {
        self.failed
    }

    /// Answers every request with `failure` until it is told `None`.
    pub fn fail(&mut self, failure: Option<ApiFailure>) {
        self.failing = failure;
    }
}
