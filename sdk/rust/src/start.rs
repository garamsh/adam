//! What a part is given when it is started. [`Started`] reads the `Start` of
//! `adam/start/v1alpha1/start.proto`; [`Inherited`] reads the `StartInfo` of the contract that is
//! spoken today, and goes with it.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};

use adam_contract::plugin::v1beta1::StartInfo;
use adam_contract::start::v1alpha1::Start;
use prost::Message;
use rustix::fs::FileType;
use rustix::io::FdFlags;

use crate::given::Part;

/// The descriptor of the main socket.
pub const MAIN: RawFd = 3;
/// The descriptor of the halt socket.
pub const HALT: RawFd = 4;
/// The descriptor of the file with the `StartInfo` or the `Start`.
pub const INFO: RawFd = 5;
/// The descriptor of the file with the key of a model's API, empty for a plugin without one.
pub const KEY: RawFd = 6;

static TAKEN: AtomicBool = AtomicBool::new(false);

/// The key of a model's API. It is not printed by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// Reads a key to the end of its file. A line break at the end is no part of it. An empty file is
    /// no key.
    fn read(file: OwnedFd) -> io::Result<Option<Self>> {
        let text = String::from_utf8(read(file)?)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the key is not text"))?;
        let key = text.trim_end_matches(['\r', '\n']);
        Ok((!key.is_empty()).then(|| Self(key.to_owned())))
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
    /// Takes the descriptors, once in a process. It fails when one of them is missing: whoever
    /// started the process broke the contract, and the plugin ends. No child process inherits them.
    pub fn take() -> io::Result<Self> {
        let (main, halt, info, key) = take::<StartInfo>()?;
        Ok(Self {
            main,
            halt,
            info,
            key,
        })
    }
}

/// What the process of a part inherited.
#[derive(Debug)]
pub struct Started {
    /// The socket of ordinary words.
    pub main: UnixStream,
    /// The socket of urgent words.
    pub halt: UnixStream,
    /// What the spec says for this part.
    pub part: Part,
    /// The key, where the part has one.
    pub key: Option<Key>,
}

impl Started {
    /// As [`Inherited::take`], for a part that is started with a `Start`. A process takes its
    /// descriptors once, by one of the two.
    pub fn take() -> io::Result<Self> {
        let (main, halt, start, key) = take::<Start>()?;
        Ok(Self {
            main,
            halt,
            part: start.into(),
            key,
        })
    }
}

fn take<M: Message + Default>() -> io::Result<(UnixStream, UnixStream, M, Option<Key>)> {
    if TAKEN.swap(true, Ordering::SeqCst) {
        return Err(io::Error::other("the descriptors were already taken"));
    }
    for (number, socket) in [(MAIN, true), (HALT, true), (INFO, false), (KEY, false)] {
        look(number, socket).map_err(|problem| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("descriptor {number} {problem}"),
            )
        })?;
    }
    let [main, halt, info, key] = [MAIN, HALT, INFO, KEY].map(claim);
    let info = M::decode(read(info?)?.as_slice())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok((main?.into(), halt?.into(), info, Key::read(key?)?))
}

/// Makes sure that the number came from whoever started the process.
#[expect(
    unsafe_code,
    reason = "a number inherited from the parent has no safe owner"
)]
fn look(number: RawFd, socket: bool) -> Result<(), &'static str> {
    // SAFETY: the number is only looked at here. The kernel answers EBADF when nothing is open there.
    let file = unsafe { BorrowedFd::borrow_raw(number) };
    let flags = rustix::io::fcntl_getfd(file).map_err(|_| "was not inherited")?;
    // What closes when a program is started did not come through one: this process opened it.
    if flags.contains(FdFlags::CLOEXEC) {
        return Err("was not inherited, and this process opened it");
    }
    let stat = rustix::fs::fstat(file).map_err(|_| "cannot be looked at")?;
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Socket if socket => Ok(()),
        FileType::RegularFile | FileType::Fifo if !socket => Ok(()),
        _ if socket => Err("is not a socket"),
        _ => Err("is not a file to read to its end"),
    }
}

#[expect(
    unsafe_code,
    reason = "a number inherited from the parent has no safe owner"
)]
fn claim(number: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: `take` runs once and has looked at the number: it is open and would pass to a child
    // process. std opens nothing so, so no other owner is in this process.
    let file = unsafe { OwnedFd::from_raw_fd(number) };
    rustix::io::fcntl_setfd(&file, FdFlags::CLOEXEC)?;
    Ok(file)
}

fn read(file: OwnedFd) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::from(file).read_to_end(&mut bytes)?;
    Ok(bytes)
}
