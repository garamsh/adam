//! What the disk keeps of commands: a record for each sending of an action, its output, and what stays
//! of an action that was forgotten.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder};
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adam_box::{Cause, End, Record, RecordError, State, Status, stop};
use serde::{Deserialize, Serialize};

use crate::Layout;
use crate::disk::{DiskError, failed, write_whole};

/// How many bytes of output of forgotten commands stay.
const KEPT_OUTPUT: u64 = 1 << 30;
/// Begins the name of an action's folder that is being deleted. No key begins so.
const DROPPED: &str = ".dropped-";
/// Begins the name of the file that says that all boxes of a key prefix are deleted, or being
/// deleted, by its own time.
const ERASED: &str = ".erased-";
/// The file with the core's mark of this memory. No key is spelled so.
const MEMORY_MARK: &str = ".memory-mark";
/// Most characters before the `-` that all keys of one conversation have in common: the 16 of a core's number.
const MOST_ID: usize = 16;
/// The most bytes of the text of an entry, which is about what a symbolic link holds.
const MOST_KEPT: usize = 4000;

/// Why something of a command could not be done.
#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    /// The name was used before.
    #[error("the name was used before")]
    Exists,
    /// It does not name a box.
    #[error("{0:?} with the number {1} does not name a box")]
    Name(String, u32),
    /// A supervisor still lives in what is to be deleted.
    #[error("{0}: its box has not ended")]
    Lives(String),
    /// A record says what no forgotten action can.
    #[error("the box {0} has not ended")]
    Running(String),
    /// What is kept cannot be read, so the name stays refused.
    #[error("what is kept of {0} cannot be read: {1}")]
    Unread(String, serde_json::Error),
    /// A record refused.
    #[error(transparent)]
    Record(#[from] RecordError),
    /// The disk refused.
    #[error(transparent)]
    Disk(#[from] DiskError),
}

/// The name of a box: one sending of one action. Only what names a box is one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BoxName {
    key: String,
    sending: u32,
}

fn is_key_text(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_key(key: &str) -> bool {
    (1..=64).contains(&key.len()) && is_key_text(key)
}

impl BoxName {
    /// A key of 1 to 64 of `a-z`, `0-9` and `-`, and a sending from 1 on.
    pub fn new(key: &str, sending: u32) -> Result<Self, CommandError> {
        if !is_key(key) || sending == 0 {
            return Err(CommandError::Name(key.to_owned(), sending));
        }
        Ok(Self {
            key: key.to_owned(),
            sending,
        })
    }

    /// The action's key.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The sending's number.
    #[must_use]
    pub fn sending(&self) -> u32 {
        self.sending
    }

    /// The name of the file that gets its output.
    #[must_use]
    pub fn output(&self) -> String {
        format!("{}.{}.log", self.key, self.sending)
    }
}

/// The part of a box's state that is over for good.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Over {
    // The names are short, so that the usual entry fits in the link itself.
    #[serde(rename = "e")]
    Ended {
        h: End,
        d: u64,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        w: String,
    },
    #[serde(rename = "n")]
    NotStarted {
        n: Cause,
        r: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        w: String,
    },
}

/// All that stays of a forgotten action: its name is refused and a late question about one of its
/// sendings is answered from it. It is the target of a symbolic link, so that it is made whole by
/// one write and takes no block of its own when it is short.
#[derive(Serialize, Deserialize)]
struct Entry {
    /// When the action was forgotten, in seconds since 1970.
    a: u64,
    s: BTreeMap<u32, Over>,
}

impl Entry {
    fn text(mut self) -> serde_json::Result<String> {
        let text = serde_json::to_string(&self)?;
        if text.len() <= MOST_KEPT {
            return Ok(text);
        }
        // The sentences are the only long part, and the cause says enough without them.
        for over in self.s.values_mut() {
            match over {
                Over::Ended { w, .. } => w.clear(),
                Over::NotStarted { r, w, .. } => {
                    r.clear();
                    w.clear();
                }
            }
        }
        serde_json::to_string(&self)
    }
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The names in a folder that begin with this. A name that is not text is none of the launcher's.
fn names_with(folder: &Path, prefix: &str) -> Result<Vec<String>, DiskError> {
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).map_err(failed("list", folder))? {
        let name = entry.map_err(failed("list", folder))?.file_name();
        if let Some(name) = name.to_str().filter(|n| n.starts_with(prefix)) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

/// Whether this is a file that a crash left half written: a key's is a folder.
fn is_unfinished(name: &str, path: &Path) -> bool {
    name.starts_with("new-") && fs::symlink_metadata(path).is_ok_and(|found| found.is_file())
}

/// Removes a file or a folder that may be gone already.
fn remove(path: &Path) -> Result<(), DiskError> {
    let removed = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(failed("remove", path)(error)),
        _ => Ok(()),
    }
}

fn sync(folder: &Path) -> Result<(), DiskError> {
    fs::File::open(folder)
        .and_then(|f| f.sync_all())
        .map_err(failed("sync", folder))
}

/// The commands of one body on its disk. Nothing here waits, so on the launcher's one thread each
/// call is whole before the next.
#[derive(Clone, Debug)]
pub struct Commands {
    at: Layout,
}

impl Commands {
    /// Those of the body with this layout, whose folders exist.
    #[must_use]
    pub fn of(at: Layout) -> Self {
        Self { at }
    }

    /// The record of a box.
    #[must_use]
    pub fn record(&self, name: &BoxName) -> Record {
        Record::at(
            self.at
                .boxes()
                .join(&name.key)
                .join(name.sending.to_string()),
        )
    }

    /// Takes the name of a box on the disk.
    pub fn take(&self, name: &BoxName) -> Result<Record, CommandError> {
        if self.is_forgotten(&name.key) || self.is_erased(&name.key) {
            return Err(CommandError::Exists);
        }
        let folder = self.at.boxes().join(&name.key);
        match DirBuilder::new().mode(0o700).create(&folder) {
            Ok(()) => sync(&self.at.boxes())?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failed("make", &folder)(error).into()),
        }
        let record = Record::make(self.record(name).path()).map_err(|error| match error {
            RecordError::Exists => CommandError::Exists,
            other => CommandError::Record(other),
        })?;
        sync(&folder)?;
        Ok(record)
    }

    /// Whether the key belongs to a conversation whose boxes were deleted.
    #[must_use]
    pub fn is_erased(&self, key: &str) -> bool {
        key.split_inclusive('-')
            .next()
            .is_some_and(|prefix| self.at.boxes().join(format!("{ERASED}{prefix}")).exists())
    }

    /// Whether the name of an action is refused for having been forgotten.
    #[must_use]
    pub fn is_forgotten(&self, key: &str) -> bool {
        fs::symlink_metadata(self.at.forgotten().join(key)).is_ok()
    }

    /// The sendings of an action that have a folder.
    pub fn sendings(&self, key: &str) -> Result<Vec<BoxName>, DiskError> {
        let folder = self.at.boxes().join(key);
        match names_with(&folder, "") {
            Ok(names) => Ok(names
                .iter()
                .filter_map(|n| BoxName::new(key, n.parse().ok()?).ok())
                .collect()),
            Err(error) if error.source.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// Keeps the core's mark of this memory. It is in the folder of the records, so that it is lost
    /// with them.
    pub fn keep_mark(&self, mark: u64) -> Result<(), DiskError> {
        write_whole(&self.at.boxes().join(MEMORY_MARK), &mark.to_be_bytes())
    }

    /// The mark that was kept last, and 0 when there is none.
    pub fn memory_mark(&self) -> Result<u64, DiskError> {
        let path = self.at.boxes().join(MEMORY_MARK);
        match fs::read(&path) {
            Ok(held) => held.try_into().map(u64::from_be_bytes).map_err(|_| {
                let short = io::Error::new(ErrorKind::InvalidData, "it does not hold 8 bytes");
                failed("read", &path)(short)
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(0),
            Err(error) => Err(failed("read", &path)(error)),
        }
    }

    /// Every box that is not of a forgotten action, and why what is kept of others cannot be read.
    /// One that cannot be read hides no other.
    pub fn all(&self) -> Result<(Vec<BoxName>, Vec<DiskError>), DiskError> {
        let (mut all, mut unread) = (Vec::new(), Vec::new());
        for key in names_with(&self.at.boxes(), "")? {
            // A folder beside an entry is what is left of forgetting it.
            if is_key(&key) && !self.is_forgotten(&key) {
                match self.sendings(&key) {
                    Ok(sendings) => all.extend(sendings),
                    Err(error) => unread.push(error),
                }
            }
        }
        Ok((all, unread))
    }

    fn entry(&self, key: &str) -> Result<Option<Entry>, CommandError> {
        let path = self.at.forgotten().join(key);
        let text = match fs::read_link(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(failed("read", &path)(error).into()),
        };
        serde_json::from_slice(text.as_os_str().as_encoded_bytes())
            .map(Some)
            .map_err(|error| CommandError::Unread(key.to_owned(), error))
    }

    /// The state of a box of a forgotten action, when it is one.
    pub fn forgotten_state(&self, name: &BoxName) -> Result<Option<State>, CommandError> {
        let over = self
            .entry(&name.key)?
            .and_then(|mut e| e.s.remove(&name.sending));
        Ok(over.map(|over| match over {
            Over::Ended { h, d, w } => State {
                status: Status::Ended { end: h, dropped: d },
                why: w,
            },
            Over::NotStarted { n, r, w } => State {
                status: Status::NotStarted {
                    cause: n,
                    reason: r,
                },
                why: w,
            },
        }))
    }

    /// Writes the entry of an action whose sendings have all ended.
    fn keep(&self, key: &str, at: SystemTime) -> Result<(), CommandError> {
        let mut entry = Entry {
            a: seconds(at),
            s: BTreeMap::new(),
        };
        for name in self.sendings(key)? {
            let state = self.record(&name).state()?;
            let over = match state.status {
                // What runs would go on without anyone who could still find it.
                Status::Waiting | Status::Running => {
                    return Err(CommandError::Running(name.output()));
                }
                Status::Ended { end, dropped } => Over::Ended {
                    h: end,
                    d: dropped,
                    w: state.why,
                },
                Status::NotStarted { cause, reason } => Over::NotStarted {
                    n: cause,
                    r: reason,
                    w: state.why,
                },
            };
            entry.s.insert(name.sending, over);
        }
        let path = self.at.forgotten().join(key);
        let text = entry
            .text()
            .map_err(|error| CommandError::Unread(key.to_owned(), error))?;
        match std::os::unix::fs::symlink(text, &path) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => {
                Err(failed("keep", &path)(error).into())
            }
            _ => Ok(()),
        }
    }

    /// Forgets an action: what is kept of it shrinks to its entry. Its outputs stay.
    pub fn forget(&self, key: &str, now: SystemTime) -> Result<(), CommandError> {
        if !is_key(key) {
            return Err(CommandError::Name(key.to_owned(), 0));
        }
        if !self.is_forgotten(key) {
            if !self.at.boxes().join(key).exists() {
                // Nothing was ever kept of it.
                return Ok(());
            }
            stop::at("forget.before");
            self.keep(key, now)?;
            sync(&self.at.forgotten())?;
            stop::at("forget.after");
        }
        self.fold(&[key.to_owned()])
    }

    /// Removes the folders of actions that have an entry, and their outputs that are empty. A folder
    /// in which a supervisor still lives is left for a later look.
    fn fold(&self, keys: &[String]) -> Result<(), CommandError> {
        let mut gone: Vec<PathBuf> = Vec::new();
        'keys: for key in keys {
            let folder = self.at.boxes().join(key);
            if !folder.exists() {
                continue;
            }
            let names = self.sendings(key)?;
            for name in &names {
                if self.record(name).supervisor()?.is_some() {
                    continue 'keys;
                }
            }
            for name in &names {
                let output = self.at.outputs().join(name.output());
                if fs::metadata(&output).is_ok_and(|m| m.len() == 0) {
                    remove(&output)?;
                }
            }
            // First under another name, so that a crash leaves no part of it that looks like a box.
            stop::at("fold.before");
            let away = self.at.boxes().join(format!("{DROPPED}{key}"));
            fs::rename(&folder, &away).map_err(failed("rename", &folder))?;
            gone.push(away);
        }
        if gone.is_empty() {
            return Ok(());
        }
        sync(&self.at.boxes())?;
        stop::at("fold-name.after");
        for away in gone {
            remove(&away)?;
        }
        stop::at("fold.after");
        Ok(())
    }

    /// Deletes the outputs, the folder and the entry of an action.
    fn drop_action(&self, key: &str) -> Result<(), CommandError> {
        let mut names: BTreeSet<BoxName> = self.sendings(key)?.into_iter().collect();
        // An entry that cannot be read names nothing, and goes with the rest.
        if let Ok(Some(entry)) = self.entry(key) {
            names.extend(entry.s.keys().filter_map(|n| BoxName::new(key, *n).ok()));
        }
        for name in names {
            remove(&self.at.outputs().join(name.output()))?;
        }
        stop::at("drop.before");
        self.fold(&[key.to_owned()])?;
        if self.at.boxes().join(key).exists() {
            return Err(CommandError::Lives(key.to_owned()));
        }
        // The entry goes last: for as long as it is there, the name is refused.
        remove(&self.at.forgotten().join(key))?;
        stop::at("drop.after");
        Ok(())
    }

    /// The first step of deleting all boxes of a conversation: from here on none starts under this
    /// prefix. Returns the boxes that may have processes, for the caller to end.
    pub fn mark_erased(&self, prefix: &str) -> Result<Vec<BoxName>, CommandError> {
        let boxes = self.under(prefix)?;
        let mark = self.at.boxes().join(format!("{ERASED}{prefix}"));
        if !mark.exists() {
            stop::at("erase-mark.before");
            write_whole(&mark, b"")?;
            stop::at("erase-mark.after");
        }
        Ok(boxes)
    }

    /// The boxes of a conversation that may have processes. Fails where `prefix` is not what the
    /// keys of one conversation begin with.
    pub fn under(&self, prefix: &str) -> Result<Vec<BoxName>, CommandError> {
        let conversation = prefix.strip_suffix('-').is_some_and(|id| {
            (1..=MOST_ID).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
        if !conversation {
            return Err(CommandError::Name(prefix.to_owned(), 0));
        }
        let mut boxes = Vec::new();
        for key in names_with(&self.at.boxes(), prefix)? {
            boxes.extend(self.sendings(&key)?);
        }
        Ok(boxes)
    }

    /// The last step, once the boxes of `mark_erased` or `under` have ended: deletes all that is kept under the
    /// prefix.
    pub fn erase(&self, prefix: &str) -> Result<(), CommandError> {
        let mut keys: BTreeSet<String> =
            names_with(&self.at.boxes(), prefix)?.into_iter().collect();
        keys.extend(names_with(&self.at.forgotten(), prefix)?);
        stop::at("erase.before");
        for key in &keys {
            self.drop_action(key)?;
        }
        // What an earlier try left whose folder was gone already.
        for (folder, begin) in [
            (self.at.outputs(), prefix.to_owned()),
            (self.at.boxes(), format!("{DROPPED}{prefix}")),
            (self.at.forgotten(), prefix.to_owned()),
        ] {
            for name in names_with(&folder, &begin)? {
                remove(&folder.join(name))?;
            }
            sync(&folder)?;
        }
        stop::at("erase.after");
        Ok(())
    }

    /// Deletes what was kept of forgotten commands for `kept_for`, and the oldest of their output
    /// when it is too much. It also goes on with what a crash cut short.
    pub fn drop_forgotten(&self, now: SystemTime, kept_for: Duration) -> Result<(), CommandError> {
        let old = |at: SystemTime| now.duration_since(at).is_ok_and(|age| age >= kept_for);
        let mut over = Vec::new();
        for name in names_with(&self.at.boxes(), "")? {
            let path = self.at.boxes().join(&name);
            if name.starts_with(DROPPED) || is_unfinished(&name, &path) {
                remove(&path)?;
            } else if name.starts_with(ERASED) {
                // Once no request of before can still come.
                let made = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .map_err(failed("look at", &path))?;
                if old(made) {
                    remove(&path)?;
                }
            } else if self.is_forgotten(&name) {
                over.push(name);
            }
        }
        // The entries are on the disk before a folder goes.
        sync(&self.at.forgotten())?;
        self.fold(&over)?;

        let mut outputs: Vec<(u64, PathBuf, u64)> = Vec::new();
        for key in names_with(&self.at.forgotten(), "")? {
            // One that cannot be read stays, and its name stays refused.
            let Ok(Some(entry)) = self.entry(&key) else {
                continue;
            };
            // A time that no clock has is one that never gets old.
            if UNIX_EPOCH
                .checked_add(Duration::from_secs(entry.a))
                .is_some_and(old)
            {
                match self.drop_action(&key) {
                    Ok(()) | Err(CommandError::Lives(_)) => continue,
                    Err(error) => return Err(error),
                }
            }
            for sending in entry.s.keys() {
                let Ok(name) = BoxName::new(&key, *sending) else {
                    continue;
                };
                let path = self.at.outputs().join(name.output());
                match fs::metadata(&path) {
                    Ok(meta) => outputs.push((entry.a, path, meta.len())),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(failed("look at", &path)(error).into()),
                }
            }
        }
        // The newest first.
        outputs.sort_by_key(|output| std::cmp::Reverse(output.0));
        let mut total = 0_u64;
        for (_, path, size) in outputs {
            total = total.saturating_add(size);
            if total > KEPT_OUTPUT {
                remove(&path)?;
            }
        }
        Ok(())
    }
}
