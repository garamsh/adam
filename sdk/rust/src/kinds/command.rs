//! The kind `command`: a script that runs on a computer.

use std::collections::BTreeMap;

use adam_contract::command::v1beta1 as wire;
use bytes::Bytes;
use prost::{DecodeError, Message};

use crate::connection::{PIECE, Reporter, Sending};
use crate::session::SessionError;

/// The kind's name.
pub const KIND: &str = "adam.garam.sh/command/v1beta1";
/// The action type that starts a script.
pub const START: &str = "start";
/// The stream of what a script prints.
pub const OUTPUT: &str = "output";

/// What `start` asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// Given to the shell with `-c`.
    pub script: String,
    /// Where it runs, or empty.
    pub folder: String,
    /// Its variables.
    pub environment: BTreeMap<String, String>,
}

impl Start {
    /// The arguments of the action. A brain that may ask again keeps these bytes.
    pub fn encode(&self) -> Bytes {
        let start = wire::Start {
            script: self.script.clone(),
            folder: self.folder.clone(),
            environment: self.environment.clone().into_iter().collect(),
        };
        start.encode_to_vec().into()
    }

    /// Reads the arguments of the action.
    ///
    /// # Errors
    ///
    /// When they are none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let start = wire::Start::decode(bytes)?;
        Ok(Self {
            script: start.script,
            folder: start.folder,
            environment: start.environment.into_iter().collect(),
        })
    }
}

/// The action type that sends a running script a signal.
pub const SIGNAL: &str = "signal";

/// What `signal` asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signal {
    /// The key of the `start` whose script gets it.
    pub start_key: String,
    /// The signal's name, without `SIG`.
    pub signal: String,
}

impl Signal {
    /// Reads the arguments of the action.
    ///
    /// # Errors
    ///
    /// When they are none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let signal = wire::Signal::decode(bytes)?;
        Ok(Self {
            start_key: signal.start_key,
            signal: signal.signal,
        })
    }
}

/// What a `command` device says of itself at registration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Values {
    /// The system's name.
    pub os: String,
    /// The shell that scripts are given to.
    pub shell: String,
    /// Where a script without a folder runs.
    pub folder: String,
    /// The user scripts run as.
    pub user: String,
    /// The most bytes kept of one script's output.
    pub max_output_bytes: u64,
}

impl Values {
    /// The values of the device.
    pub fn encode(&self) -> Bytes {
        let values = wire::Values {
            os: self.os.clone(),
            shell: self.shell.clone(),
            folder: self.folder.clone(),
            user: self.user.clone(),
            max_output_bytes: self.max_output_bytes,
        };
        values.encode_to_vec().into()
    }
}

/// The detail of a `start` that runs: the file that gets all it prints.
pub fn running(output_path: &str) -> Bytes {
    let running = wire::StartRunning {
        output_path: output_path.to_owned(),
    };
    running.encode_to_vec().into()
}

/// Why a script did not run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartFailure {
    /// None of the others; the end's sentence says it.
    #[default]
    Unspecified,
    /// Its folder cannot be used.
    Folder,
    /// There is no process, memory or disk for it.
    NoRoom,
}

impl StartFailure {
    /// The detail of the end.
    pub fn encode(self) -> Bytes {
        use wire::StartFailureReason as R;
        let reason = match self {
            Self::Unspecified => R::Unspecified,
            Self::Folder => R::Folder,
            Self::NoRoom => R::NoRoom,
        };
        let failure = wire::StartFailure {
            reason: reason.into(),
        };
        failure.encode_to_vec().into()
    }
}

/// Why a signal was not sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignalFailure {
    /// None of the others; the end's sentence says it.
    #[default]
    Unspecified,
    /// No script runs under the key.
    NotRunning,
    /// There is no signal of the name.
    UnknownSignal,
}

impl SignalFailure {
    /// The detail of the end.
    pub fn encode(self) -> Bytes {
        use wire::SignalFailureReason as R;
        let reason = match self {
            Self::Unspecified => R::Unspecified,
            Self::NotRunning => R::NotRunning,
            Self::UnknownSignal => R::UnknownSignal,
        };
        let failure = wire::SignalFailure {
            reason: reason.into(),
        };
        failure.encode_to_vec().into()
    }
}

/// How a script ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum How {
    /// It is not said.
    #[default]
    Unknown,
    /// It exited.
    Exit(i32),
    /// A signal ended it.
    Signal(i32),
}

/// The detail of the end of a script that ran.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ran {
    /// How.
    pub how: How,
    /// The file with all it printed, or empty.
    pub output_path: String,
    /// How many bytes it printed.
    pub output_bytes: u64,
    /// The first of them.
    pub head: Bytes,
    /// The last of them.
    pub tail: Bytes,
    /// How many were not kept.
    pub dropped_bytes: u64,
}

impl Ran {
    /// The detail of the end.
    pub fn encode(&self) -> Bytes {
        let how = match self.how {
            How::Unknown => None,
            How::Exit(status) => Some(wire::start_end::How::ExitStatus(status)),
            How::Signal(signal) => Some(wire::start_end::How::Signal(signal)),
        };
        let end = wire::StartEnd {
            how,
            output_path: self.output_path.clone(),
            output_bytes: self.output_bytes,
            head: self.head.clone(),
            tail: self.tail.clone(),
            dropped_bytes: self.dropped_bytes,
        };
        end.encode_to_vec().into()
    }

    /// Reads the detail of an end.
    ///
    /// # Errors
    ///
    /// When it is none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let end = wire::StartEnd::decode(bytes)?;
        let how = match end.how {
            None => How::Unknown,
            Some(wire::start_end::How::ExitStatus(status)) => How::Exit(status),
            Some(wire::start_end::How::Signal(signal)) => How::Signal(signal),
        };
        Ok(Self {
            how,
            output_path: end.output_path,
            output_bytes: end.output_bytes,
            head: end.head,
            tail: end.tail,
            dropped_bytes: end.dropped_bytes,
        })
    }
}

/// Reports what a script printed, of any length, from `offset` on. Returns the offset after it.
///
/// # Errors
///
/// When the core is lost.
pub async fn write_output(
    reporter: &Reporter,
    sending: &Sending,
    mut offset: u64,
    printed: &[u8],
) -> Result<u64, SessionError> {
    for piece in printed.chunks(PIECE) {
        let next = offset + piece.len() as u64;
        let data = wire::Output {
            data: Bytes::copy_from_slice(piece),
        };
        let data = data.encode_to_vec().into();
        reporter.output(sending, OUTPUT, offset, next, data).await?;
        offset = next;
    }
    Ok(offset)
}

/// The bytes that one piece of the stream holds.
///
/// # Errors
///
/// When it is no piece of it.
pub fn read_output(data: &[u8]) -> Result<Bytes, DecodeError> {
    Ok(wire::Output::decode(data)?.data)
}
