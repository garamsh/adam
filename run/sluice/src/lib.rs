//! The body's own sluice as the launcher's gateway: a process that outlives the launcher as the boxes
//! do, whose table this crate alone writes.
//!
//! No secret is in an error, in what this crate reports, in a debug output or in a file: a value leaves
//! it only sealed to the key of the sluice that it goes to.

mod api;
mod gateway;
mod info;
mod process;
mod seal;
mod sys;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zeroize::Zeroizing;

pub use gateway::Gateway;
pub use info::{Fields, GitHubApp, Llm, OauthRefresh, VALUE_LABEL};
pub use seal::{SealError, check_value, seal};

/// The release of sluice whose table and seal this crate speaks: a sluice of it that a launcher before
/// this one started goes on.
pub const RELEASE: &str = "v0.1.0-dev.12";

/// The first release of sluice that can be run as a part of a product: it knows `--replace` and
/// `--instance`, and takes a table for one process alone.
const OLDEST: &str = "v0.1.0-dev.11";
/// A box's socket in its folder.
const SOCKET: &str = "gateway.sock";
/// The length of a box's id in the table, which names its folder too.
const ID_LENGTH: usize = 16;
/// The longest path of a socket that sluice takes.
const MAX_SOCKET_PATH: usize = 103;
/// From how many bytes on the log begins anew with a new sluice.
const MAX_LOG: u64 = 1 << 20;

// Every wait has an end, and these are all of them.

/// How long a sluice that works takes at most to say so.
const HEALTH_WITHIN: Duration = Duration::from_secs(2);
/// How long a change may take, a new sluice in the place of one that hangs included.
const CHANGE_WITHIN: Duration = Duration::from_secs(40);
/// How long one has to end by itself, and then again after it is killed.
const END_WITHIN: Duration = Duration::from_secs(10);
/// How long after a failed answer the end of one that died may still be unknown.
const SEEN_ENDED_WITHIN: Duration = Duration::from_secs(1);
/// How often a sluice that is starting is asked whether it is up.
const ASK_EVERY: Duration = Duration::from_millis(20);
/// The time between two looks at whether it works, when [`Config::every`] is not set.
const EVERY: Duration = Duration::from_secs(3);
/// The longest time between two starts of a sluice that does not stay.
const MAX_PAUSE: Duration = Duration::from_secs(60);

/// What a [`Gateway`] needs.
#[derive(Clone, Debug)]
pub struct Config {
    /// The path of sluice.
    pub program: PathBuf,
    /// Holds its keys and its sockets, and no box holds that. It is made when it is not there.
    pub folder: PathBuf,
    /// The time between two looks at whether it works; three seconds when not set.
    pub every: Option<Duration>,
}

/// A secret's value. It prints as `<set>`, never as itself, and is wiped when it is dropped.
#[derive(Clone)]
pub struct Value(Zeroizing<Vec<u8>>);

impl Value {
    /// The value of these bytes.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<set>")
    }
}

/// A value that the gateway puts in the place of a placeholder.
#[derive(Clone, Debug)]
pub struct Secret {
    /// Its name, which errors say.
    pub name: String,
    /// The hosts that it is put in for.
    pub hosts: Vec<String>,
    /// What the box sends in its place.
    pub placeholder: String,
    /// The value.
    pub value: Value,
}

/// What one box may reach.
#[derive(Clone, Debug, Default)]
pub struct Door {
    /// Names the box.
    pub box_name: String,
    /// `<host>:<port>` each.
    pub hosts: Vec<String>,
    /// Those of `hosts` that may be at a private address.
    pub private_hosts: Vec<String>,
    /// Put in outside the box.
    pub secrets: Vec<Secret>,
}

/// Where a box finds its door.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opening {
    /// On the machine, with the socket and nothing that another box should not see. The box gets the
    /// folder, so that it finds a socket that was made anew.
    pub folder: PathBuf,
    /// The socket's name in `folder`.
    pub socket: &'static str,
    /// Signs, in PEM, what the gateway answers for the hosts of a secret. Empty without one.
    pub ca: Vec<u8>,
}

/// What the watch of a [`Gateway`] did or found, for the caller's log.
#[derive(Debug)]
pub enum Event {
    /// Sluice is started again.
    StartedAgain(String),
    /// The boxes have no way to the network until a later try.
    NoWay {
        /// Why.
        error: SluiceError,
        /// When the next try is.
        next_try: Duration,
    },
    /// Sluice is not there any more, and no box needs it.
    GoneUnneeded(String),
    /// Which release a sluice is, is not known; it is taken as it is.
    UnknownRelease(String),
}

/// Why a [`Gateway`] could not do what was asked.
#[derive(Debug, thiserror::Error)]
pub enum SluiceError {
    /// The machine did not do it.
    #[error("{what}: {error}")]
    Io {
        /// What was being done.
        what: String,
        /// What came instead.
        #[source]
        error: io::Error,
    },
    /// The control API of sluice did not answer.
    #[error("egress control API: {0}")]
    Unanswered(String),
    /// The control API of sluice refused.
    #[error("egress control API {status}: {message}")]
    Refused {
        /// The status of the answer.
        status: u16,
        /// What sluice says.
        message: String,
    },
    /// A secret cannot go to sluice.
    #[error("the secret {name}: {error}")]
    Secret {
        /// Its name.
        name: String,
        /// Why not.
        #[source]
        error: SealError,
    },
    /// The folder is too long a path for a socket in it.
    #[error("{} is too long: the path of a socket in it has {bytes} bytes, and at most {MAX_SOCKET_PATH} are possible", folder.display())]
    TooLong {
        /// The folder.
        folder: PathBuf,
        /// The length of the path of a socket in it.
        bytes: usize,
    },
    /// The sluice is too old.
    #[error("{} is {found}, which is too old: the launcher needs sluice {OLDEST} or later", program.display())]
    TooOld {
        /// The program.
        program: PathBuf,
        /// What says that it is.
        found: String,
    },
    /// Sluice ended before it was up.
    #[error("sluice ended at its start ({status}): {said}")]
    Ended {
        /// How it ended.
        status: String,
        /// The last line of its log.
        said: String,
    },
    /// Sluice was not up in time.
    #[error("sluice did not come up in {CHANGE_WITHIN:?}")]
    NotUp,
    /// Sluice has no key to seal to.
    #[error("sluice has no key")]
    NoKey,
    /// The one that listens does not end, also when killed.
    #[error("end sluice: it does not end")]
    Unending,
}

fn io_at(what: impl Into<String>) -> impl FnOnce(io::Error) -> SluiceError {
    let what = what.into();
    |error| SluiceError::Io { what, error }
}

/// The sluice that came with a program lies beside it.
///
/// # Errors
///
/// [`io::ErrorKind::NotFound`] without one, and an error when what is there is no file.
pub fn find(program: &Path) -> io::Result<PathBuf> {
    let path = program.with_file_name("sluice");
    if std::fs::metadata(&path)?.is_file() {
        Ok(path)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{}: not a file", path.display()),
        ))
    }
}
