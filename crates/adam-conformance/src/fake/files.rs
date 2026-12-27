//! The actions of the kind `files`, on a folder of this machine.

use std::fs;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use adam_contract::core::v1alpha1::{End, EndReason, Outcome};
use adam_contract::files::v1alpha1::{
    Entry, EntryType, Failure, FailureReason, List, ListEnd, Read as ReadFile, ReadEnd, Remove,
    RemoveEnd, Search, SearchEnd, Write, WriteEnd, write::From,
};
use prost::Message;
use sha2::{Digest, Sha256};

use crate::boxes::random_text;
use crate::fake::Faults;

/// Largest content of one read or write.
pub const MAX_CONTENT: u64 = 8 * 1024 * 1024;
const MOST_ENTRIES: usize = 10_000;
const MOST_BYTES: usize = 8 * 1024 * 1024;

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &["follows-links", "ignores-digest"];

/// The files a device reaches.
#[derive(Clone, Debug)]
pub struct Files {
    /// What a relative path starts from.
    pub folder: PathBuf,
    /// Every folder that it reaches, and whether it may change what is in it.
    pub folders: Vec<(PathBuf, bool)>,
    /// The outputs of commands. Only read.
    pub outputs: PathBuf,
    /// What is wrong with it.
    pub faults: Faults,
}

struct Refused(FailureReason, String, Failure);

type Answer<T> = Result<T, Refused>;

fn refused(reason: FailureReason, message: impl Into<String>) -> Refused {
    Refused(reason, message.into(), Failure::default())
}

impl Refused {
    fn of(error: io::Error) -> Self {
        let reason = match error.kind() {
            ErrorKind::NotFound => FailureReason::NotFound,
            ErrorKind::PermissionDenied => FailureReason::NoRight,
            ErrorKind::StorageFull => FailureReason::NoRoom,
            ErrorKind::NotADirectory | ErrorKind::IsADirectory => FailureReason::WrongType,
            _ => FailureReason::Unspecified,
        };
        refused(reason, error.to_string())
    }
}

fn digest(content: &[u8]) -> Vec<u8> {
    Sha256::digest(content).to_vec()
}

impl Files {
    /// Does one action.
    pub fn act(&self, action: &str, arguments: &[u8]) -> End {
        let answer = match action {
            "read" => decode(arguments).and_then(|a| self.read(&a)),
            "write" => decode(arguments).and_then(|a| self.write(&a)),
            "remove" => decode(arguments).and_then(|a| self.remove(&a)),
            "list" => decode(arguments).and_then(|a| self.list(&a)),
            "search" => decode(arguments).and_then(|a| self.search(&a)),
            _ => Err(refused(FailureReason::Unspecified, "no such action")),
        };
        match answer {
            Ok(detail) => End {
                outcome: Outcome::Done.into(),
                detail: detail.into(),
                ..End::default()
            },
            Err(Refused(reason, message, failure)) => End {
                outcome: Outcome::Failed.into(),
                reason: EndReason::Kind.into(),
                message,
                detail: Failure {
                    reason: reason.into(),
                    ..failure
                }
                .encode_to_vec()
                .into(),
                ..End::default()
            },
        }
    }

    fn find(&self, path: &str, change: bool) -> Answer<PathBuf> {
        let given = Path::new(path);
        let strange = given
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::RootDir));
        if strange || path.split('/').any(|part| part == "." || part == "..") {
            return Err(refused(FailureReason::NoRight, "a path has no `.` or `..`"));
        }
        let full = self.folder.join(given);
        // The innermost one says what may be done.
        let holds = self
            .folders
            .iter()
            .map(|(folder, writable)| (folder, *writable))
            .chain([(&self.outputs, false)])
            .filter(|(folder, _)| full.starts_with(folder))
            .max_by_key(|(folder, _)| folder.components().count());
        let base = match holds {
            None => return Err(refused(FailureReason::NoRight, "outside every folder")),
            Some((_, false)) if change => {
                return Err(refused(FailureReason::NoRight, "the folder is only read"));
            }
            Some((folder, _)) => folder,
        };
        let mut now = base.clone();
        for part in full.strip_prefix(base).unwrap_or(&full).components() {
            now.push(part);
            if now.is_symlink() && !self.faults.has("follows-links") {
                let leads_to = fs::read_link(&now).map_err(Refused::of)?;
                return Err(Refused(
                    FailureReason::Link,
                    "the path passes a symbolic link".to_owned(),
                    Failure {
                        leads_to: leads_to.to_string_lossy().into_owned(),
                        ..Failure::default()
                    },
                ));
            }
        }
        Ok(full)
    }

    /// The content of a file, or `None` where nothing is.
    fn content(&self, path: &Path) -> Answer<Option<Vec<u8>>> {
        match fs::metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Refused::of(error)),
            Ok(meta) if !meta.is_file() => {
                Err(refused(FailureReason::WrongType, "it is not a file"))
            }
            Ok(_) => fs::read(path).map(Some).map_err(Refused::of),
        }
    }

    fn read(&self, action: &ReadFile) -> Answer<Vec<u8>> {
        let path = self.find(&action.path, false)?;
        let whole = self
            .content(&path)?
            .ok_or_else(|| refused(FailureReason::NotFound, "nothing is there"))?;
        let most = match action.max_bytes {
            0 => MAX_CONTENT,
            most if most > MAX_CONTENT => {
                return Err(refused(FailureReason::TooLarge, "at most 8 MiB at once"));
            }
            most => most,
        };
        let size = u64::try_from(whole.len()).unwrap_or(u64::MAX);
        if action.max_bytes == 0 && size.saturating_sub(action.offset) > MAX_CONTENT {
            return Err(refused(FailureReason::TooLarge, "read it in parts"));
        }
        let mut file = io::Cursor::new(&whole);
        file.seek(SeekFrom::Start(action.offset))
            .map_err(Refused::of)?;
        let mut content = Vec::new();
        file.take(most)
            .read_to_end(&mut content)
            .map_err(Refused::of)?;
        Ok(ReadEnd {
            content: content.into(),
            digest: digest(&whole).into(),
            size,
        }
        .encode_to_vec())
    }

    fn write(&self, action: &Write) -> Answer<Vec<u8>> {
        let path = self.find(&action.path, true)?;
        if action.to != digest(&action.content) {
            return Err(refused(
                FailureReason::Unspecified,
                "`to` is not the digest of the content",
            ));
        }
        let there = self.content(&path)?;
        let now = there.as_deref().map(digest);
        if now.as_deref() == Some(&action.to[..]) {
            return Ok(WriteEnd { was_there: true }.encode_to_vec());
        }
        let as_wanted = match &action.from {
            Some(From::Absent(true)) => now.is_none(),
            Some(From::Digest(from)) => now.as_deref() == Some(&from[..]),
            _ => return Err(refused(FailureReason::Unspecified, "`absent` is only true")),
        };
        if !as_wanted && !self.faults.has("ignores-digest") {
            return Err(Refused(
                FailureReason::OtherContent,
                "the file has other content".to_owned(),
                Failure {
                    digest: now.unwrap_or_default().into(),
                    ..Failure::default()
                },
            ));
        }
        let parent = path.parent().unwrap_or(&self.folder);
        fs::create_dir_all(parent).map_err(Refused::of)?;
        let beside = parent.join(format!(".adam-{}", random_text(12)));
        let put = || -> io::Result<()> {
            fs::write(&beside, &action.content)?;
            if there.is_some() {
                fs::set_permissions(&beside, fs::metadata(&path)?.permissions())?;
                fs::rename(&beside, &path)
            } else {
                // A link fails where a rename would replace a file that came meanwhile.
                fs::hard_link(&beside, &path).and_then(|()| fs::remove_file(&beside))
            }
        };
        put().map_err(|error| {
            let _ = fs::remove_file(&beside);
            match error.kind() {
                ErrorKind::AlreadyExists => refused(
                    FailureReason::OtherContent,
                    "a file was made there meanwhile",
                ),
                _ => Refused::of(error),
            }
        })?;
        Ok(WriteEnd { was_there: false }.encode_to_vec())
    }

    fn remove(&self, action: &Remove) -> Answer<Vec<u8>> {
        let path = self.find(&action.path, true)?;
        let Some(there) = self.content(&path)? else {
            return Ok(RemoveEnd { was_gone: true }.encode_to_vec());
        };
        let now = digest(&there);
        if now != action.digest && !self.faults.has("ignores-digest") {
            return Err(Refused(
                FailureReason::OtherContent,
                "the file has other content".to_owned(),
                Failure {
                    digest: now.into(),
                    ..Failure::default()
                },
            ));
        }
        fs::remove_file(&path).map_err(Refused::of)?;
        Ok(RemoveEnd { was_gone: false }.encode_to_vec())
    }

    fn list(&self, action: &List) -> Answer<Vec<u8>> {
        let folder = self.find(&action.path, false)?;
        let mut entries = Vec::new();
        for entry in fs::read_dir(&folder).map_err(Refused::of)? {
            let entry = entry.map_err(Refused::of)?;
            let meta = fs::symlink_metadata(entry.path()).map_err(Refused::of)?;
            let kind = if meta.is_symlink() {
                EntryType::Link
            } else if meta.is_dir() {
                EntryType::Folder
            } else if meta.is_file() {
                EntryType::File
            } else {
                EntryType::Unspecified
            };
            entries.push(Entry {
                path: entry.path().to_string_lossy().into_owned(),
                r#type: kind.into(),
                size: if meta.is_file() { meta.len() } else { 0 },
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let cut = cut(&mut entries, |entry| entry.path.len() + 16);
        Ok(ListEnd { entries, cut }.encode_to_vec())
    }

    fn search(&self, action: &Search) -> Answer<Vec<u8>> {
        let folder = self.find(&action.path, false)?;
        let mut paths = Vec::new();
        let mut left = vec![folder.clone()];
        while let Some(next) = left.pop() {
            for entry in fs::read_dir(&next).map_err(Refused::of)? {
                let path = entry.map_err(Refused::of)?.path();
                if path.is_symlink() {
                    continue;
                }
                if path.is_dir() {
                    left.push(path);
                } else if let Ok(below) = path.strip_prefix(&folder) {
                    let below = below.to_string_lossy().into_owned();
                    if matches_glob(&action.pattern, &below) {
                        paths.push(below);
                    }
                }
            }
        }
        paths.sort();
        let cut = cut(&mut paths, String::len);
        Ok(SearchEnd { paths, cut }.encode_to_vec())
    }
}

fn decode<M: Message + Default>(bytes: &[u8]) -> Answer<M> {
    M::decode(bytes).map_err(|error| refused(FailureReason::Unspecified, error.to_string()))
}

/// Cuts a list at its limits. Says whether something was cut.
fn cut<T>(list: &mut Vec<T>, size: impl Fn(&T) -> usize) -> bool {
    let mut bytes = 0;
    let keep = list
        .iter()
        .take(MOST_ENTRIES)
        .take_while(|item| {
            bytes += size(item);
            bytes <= MOST_BYTES
        })
        .count();
    let cut = keep < list.len();
    list.truncate(keep);
    cut
}

/// `*` and `?` stay in one part of a path, `**` passes parts.
fn matches_glob(pattern: &str, path: &str) -> bool {
    fn parts(pattern: &[&str], path: &[&str]) -> bool {
        match (pattern.split_first(), path.split_first()) {
            (None, None) => true,
            (Some((&"**", rest)), _) => {
                parts(rest, path) || path.split_first().is_some_and(|(_, p)| parts(pattern, p))
            }
            (Some((first, rest)), Some((name, below))) => {
                let (first, name) = (first.as_bytes(), name.as_bytes());
                part(first, name) && parts(rest, below)
            }
            _ => false,
        }
    }
    fn part(pattern: &[u8], name: &[u8]) -> bool {
        match (pattern.split_first(), name.split_first()) {
            (None, None) => true,
            (Some((b'*', rest)), _) => {
                part(rest, name) || name.split_first().is_some_and(|(_, n)| part(pattern, n))
            }
            (Some((p, rest)), Some((n, below))) => (*p == b'?' || p == n) && part(rest, below),
            _ => false,
        }
    }
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    parts(&pattern, &path)
}

#[cfg(test)]
mod tests {
    use super::matches_glob;

    #[test]
    fn a_star_stays_in_one_part_and_two_pass_parts() {
        assert!(matches_glob("*.txt", "a.txt"));
        assert!(!matches_glob("*.txt", "b/a.txt"));
        assert!(matches_glob("**/*.txt", "a.txt"));
        assert!(matches_glob("**/*.txt", "b/c/a.txt"));
        assert!(matches_glob("b/?.txt", "b/a.txt"));
        assert!(!matches_glob("b/?.txt", "b/aa.txt"));
    }
}
