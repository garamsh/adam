//! `list` and `search`: what is in a folder, by name.

use adam_sdk::kinds::files::{Done, Entry, EntryType};
use rustix::fs::{self, AtFlags, Dir, FileType};
use rustix::io::Errno;

use super::place::{Folder, step};
use super::{Files, Refused, Stop};

/// The most that one answer holds.
const MAX_LISTED: usize = 10_000;
const MAX_LISTED_BYTES: usize = 8 << 20;
/// The longest pattern that is taken.
const MAX_PATTERN: usize = 4096;

/// A name that a folder holds, as it is and as a message can hold it.
struct Name {
    raw: std::ffi::CString,
    readable: String,
    kind: FileType,
    size: u64,
}

/// What a folder holds, without what is gone since it was read.
fn names(folder: &Folder) -> Result<Vec<Name>, Errno> {
    let mut names = Vec::new();
    for entry in Dir::new(folder.read()?)? {
        let raw = entry?.file_name().to_owned();
        if matches!(raw.to_bytes(), b"." | b"..") {
            continue;
        }
        let info = match fs::statat(folder, &raw, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(info) => info,
            Err(Errno::NOENT) => continue,
            Err(errno) => return Err(errno),
        };
        names.push(Name {
            readable: raw.to_string_lossy().into_owned(),
            kind: FileType::from_raw_mode(info.st_mode),
            size: info.st_size.try_into().unwrap_or(0),
            raw,
        });
    }
    Ok(names)
}

/// What is left of what one answer may hold.
struct Room {
    count: usize,
    bytes: usize,
}

impl Room {
    fn new() -> Self {
        Self {
            count: MAX_LISTED,
            bytes: MAX_LISTED_BYTES,
        }
    }

    fn take(&mut self, path: &str) -> bool {
        // A path costs some bytes beside its own.
        let left = (
            self.count.checked_sub(1),
            self.bytes.checked_sub(path.len() + 16),
        );
        let (Some(count), Some(bytes)) = left else {
            return false;
        };
        (self.count, self.bytes) = (count, bytes);
        true
    }
}

/// One step of a pattern.
#[derive(Clone, Copy)]
enum Token {
    Char(char),
    /// `?`
    One,
    /// `*`
    InPart,
    /// `**`
    Any,
    /// `**/`: nothing, or whole parts.
    Parts,
}

/// A glob: `*` and `?` stay in one part of a path, `**` passes parts.
struct Glob(Vec<Token>);

impl Glob {
    fn new(pattern: &str) -> Self {
        let mut tokens = Vec::new();
        let mut rest = pattern;
        while let Some(first) = rest.chars().next() {
            let (token, length) = if rest.starts_with("**/") {
                (Token::Parts, 3)
            } else if rest.starts_with("**") {
                (Token::Any, 2)
            } else {
                match first {
                    '*' => (Token::InPart, 1),
                    '?' => (Token::One, 1),
                    other => (Token::Char(other), other.len_utf8()),
                }
            };
            tokens.push(token);
            rest = &rest[length..];
        }
        Self(tokens)
    }

    /// Goes through the path once, keeping every place of the pattern it may be at, so that no
    /// pattern makes it slow.
    fn matches(&self, path: &str) -> bool {
        let end = self.0.len();
        // `at[i]`: before token i. `inside[i]`: within the parts that token i takes.
        let (mut at, mut inside) = (vec![false; end + 1], vec![false; end + 1]);
        at[0] = true;
        self.skip(&mut at);
        for c in path.chars() {
            let (mut next, mut within) = (vec![false; end + 1], vec![false; end + 1]);
            for (i, token) in self.0.iter().enumerate() {
                if !at[i] && !inside[i] {
                    continue;
                }
                match *token {
                    Token::Char(wanted) => next[i + 1] |= wanted == c,
                    Token::One => next[i + 1] |= c != '/',
                    Token::InPart => next[i] |= c != '/',
                    Token::Any => next[i] = true,
                    Token::Parts => {
                        within[i] = true;
                        next[i + 1] |= c == '/';
                    }
                }
            }
            self.skip(&mut next);
            (at, inside) = (next, within);
        }
        at[end]
    }

    /// Passes the tokens that may take nothing.
    fn skip(&self, at: &mut [bool]) {
        for (i, token) in self.0.iter().enumerate() {
            if at[i] && matches!(token, Token::InPart | Token::Any | Token::Parts) {
                at[i + 1] = true;
            }
        }
    }
}

impl Files {
    pub(super) fn list(&self, path: &str) -> Result<Done, Refused> {
        let place = self.find(path)?;
        let listed = || -> Result<Done, Stop> {
            let folder = place.open(true, false)?;
            let mut found = names(&folder)?;
            found.sort_by(|a, b| a.raw.cmp(&b.raw));
            let (mut entries, mut cut, mut room) = (Vec::new(), false, Room::new());
            for name in found {
                let path = folder.path_of(&name.readable);
                if !room.take(&path) {
                    cut = true;
                    break;
                }
                let (entry_type, size) = match name.kind {
                    FileType::RegularFile => (EntryType::File, name.size),
                    FileType::Directory => (EntryType::Folder, 0),
                    FileType::Symlink => (EntryType::Link, 0),
                    _ => (EntryType::Other, 0),
                };
                entries.push(Entry {
                    path,
                    entry_type,
                    size,
                });
            }
            Ok(Done::List { entries, cut })
        };
        listed().map_err(|stop| stop.at(&place.path()))
    }

    pub(super) fn search(&self, path: &str, pattern: &str) -> Result<Done, Refused> {
        if pattern.len() > MAX_PATTERN {
            let message = format!("a pattern has at most {MAX_PATTERN} bytes");
            return Err(Refused::Invalid(message));
        }
        let glob = Glob::new(pattern);
        let place = self.find(path)?;
        let found = || -> Result<Done, Stop> { search(place.open(true, false)?, &glob) };
        found().map_err(|stop| stop.at(&place.path()))
    }
}

/// A folder that a search is in, with what is left to look at in it, the last first.
struct Level {
    folder: Folder,
    below: String,
    left: Vec<Name>,
}

impl Level {
    /// The files and folders of a folder, so that the paths come out sorted.
    fn new(folder: Folder, below: String) -> Result<Self, Errno> {
        let mut left = names(&folder)?;
        left.retain(|name| matches!(name.kind, FileType::RegularFile | FileType::Directory));
        // A folder stands where all that is in it does among the paths.
        let place = |name: &Name| {
            let slash = (name.kind == FileType::Directory).then_some(b'/');
            name.raw
                .to_bytes()
                .iter()
                .copied()
                .chain(slash)
                .collect::<Vec<_>>()
        };
        left.sort_by_cached_key(|name| std::cmp::Reverse(place(name)));
        Ok(Self {
            folder,
            below,
            left,
        })
    }
}

/// The files below a folder whose path matches. It follows no link. The folders it is in are kept
/// in a list, so that a deep tree takes no deep stack.
fn search(folder: Folder, glob: &Glob) -> Result<Done, Stop> {
    let mut levels = vec![Level::new(folder, String::new())?];
    let (mut paths, mut room) = (Vec::new(), Room::new());
    while let Some(level) = levels.last_mut() {
        let Some(name) = level.left.pop() else {
            levels.pop();
            continue;
        };
        let path = format!("{}{}", level.below, name.readable);
        if name.kind == FileType::Directory {
            // A name that no message can hold cannot be walked into by it.
            let Ok(text) = name.raw.to_str() else {
                continue;
            };
            // Gone, replaced or closed to this user: the rest is still worth an answer.
            let Ok(next) = step(&level.folder, text, false) else {
                continue;
            };
            match Level::new(next, path + "/") {
                Ok(next) => levels.push(next),
                Err(Errno::ACCESS) => {}
                Err(errno) => return Err(errno.into()),
            }
        } else if glob.matches(&path) {
            if !room.take(&path) {
                return Ok(Done::Search { paths, cut: true });
            }
            paths.push(path);
        }
    }
    Ok(Done::Search { paths, cut: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_stays_in_a_part_and_two_pass_parts() {
        let cases = [
            ("*.rs", "a.rs", true),
            ("*.rs", "src/a.rs", false),
            ("**/*.rs", "a.rs", true),
            ("**/*.rs", "src/deep/a.rs", true),
            ("src/**", "src/deep/a.rs", true),
            ("src/**/a", "src/a", true),
            ("src/**/a", "srca", false),
            ("a?c", "abc", true),
            ("a?c", "a/c", false),
            ("a.c", "abc", false),
            ("", "", true),
            ("", "a", false),
        ];
        for (pattern, path, matches) in cases {
            assert_eq!(
                Glob::new(pattern).matches(path),
                matches,
                "{pattern} {path}"
            );
        }
    }
}
