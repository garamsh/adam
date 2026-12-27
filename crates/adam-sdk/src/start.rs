//! What a plugin is given when it is started (`adam/plugin/v1alpha1/start.proto`).

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

use adam_contract::plugin::v1alpha1::StartInfo;
use prost::Message;

/// The descriptor of the main socket.
pub const MAIN: RawFd = 3;
/// The descriptor of the halt socket.
pub const HALT: RawFd = 4;
/// The descriptor of the file with the `StartInfo`.
pub const INFO: RawFd = 5;
/// The descriptor of the file with the key of a model's API.
pub const KEY: RawFd = 6;

/// The key of a model's API. It is not printed by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// Reads a key from an inherited descriptor and closes it. A line break at the end is no part of it.
    /// Called once for a number, before anything else could have opened it.
    pub fn read(number: RawFd) -> io::Result<Self> {
        let text = String::from_utf8(read(claim(number)?)?)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the key is not text"))?;
        Ok(Self(text.trim_end_matches(['\r', '\n']).to_owned()))
    }

    /// The key itself, for the header of a request.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

/// What the process inherited.
#[derive(Debug)]
pub struct Inherited {
    /// The main socket.
    pub main: UnixStream,
    /// The halt socket.
    pub halt: UnixStream,
    /// What the spec says for this plugin.
    pub info: StartInfo,
    /// The key, where the plugin has one.
    pub key: Option<Key>,
}

impl Inherited {
    /// Takes the descriptors. A plugin calls it once, first of all in `main`, before it opens a file
    /// or starts a thread. No child process inherits them.
    pub fn take() -> io::Result<Self> {
        let info = StartInfo::decode(read(claim(INFO)?)?.as_slice())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let key = match Key::read(KEY) {
            Ok(key) => Some(key),
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::BADF.raw_os_error()) => {
                None
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            main: claim(MAIN)?.into(),
            halt: claim(HALT)?.into(),
            info,
            key,
        })
    }
}

#[expect(
    unsafe_code,
    reason = "a number inherited from the parent has no safe owner"
)]
fn claim(number: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: the number is only looked at. rustix answers EBADF when nothing is open there.
    let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(number) };
    rustix::io::fcntl_setfd(borrowed, rustix::io::FdFlags::CLOEXEC)?;
    // SAFETY: it is open, as the call above showed, and by the contract this process owns 3 to 6 and
    // calls this once, before anything else could have opened them.
    Ok(unsafe { OwnedFd::from_raw_fd(number) })
}

fn read(file: OwnedFd) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::from(file).read_to_end(&mut bytes)?;
    Ok(bytes)
}
