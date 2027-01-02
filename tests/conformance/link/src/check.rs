//! A check starts the program under test anew, plays the core by the contract and looks only at what the program
//! says.

use std::fmt::Display;
use std::path::Path;

use crate::subject::Subject;

/// Why a check did not pass.
#[derive(Debug)]
pub struct Failure(pub String);

impl<E: Display> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

/// How a check ended.
pub type Outcome = Result<(), Failure>;

/// Ends the check unless this holds.
pub fn ensure(holds: bool, problem: impl Into<String>) -> Outcome {
    if holds {
        Ok(())
    } else {
        Err(Failure(problem.into()))
    }
}

/// One rule, and how it is looked at.
pub struct Check<S = Subject> {
    /// A short name, unique in its suite.
    pub name: &'static str,
    /// Looks at the rule. The folder is empty and the program's own for this check.
    pub run: fn(&S, &Path) -> Outcome,
}

impl<S> Clone for Check<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Check<S> {}

impl<S> Check<S> {
    /// Runs it in a folder of its own.
    pub fn pass(&self, subject: &S) -> Outcome {
        let folder = tempfile::tempdir()?;
        (self.run)(subject, folder.path())
    }
}
