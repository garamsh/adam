//! The actions of the `files` kind.

use adam_sdk::kinds::messages::files as kind;
use adam_sdk::kinds::messages::files::write::From as Before;
use adam_sdk::kinds::messages::files::{EntryType, FailureReason};
use bytes::Bytes;
use sha2::{Digest as _, Sha256};

use crate::api::{ApiError, EntryKind};
use crate::computer::Computer;
use crate::guest::{self, MAX_PATH_BYTES, clip};
use crate::stop::{self, Write};

/// Most content of one read or write. The patch of a write holds the old and the new content, and
/// MICA takes 16 MiB at most.
pub const MAX_CONTENT_BYTES: u64 = 2 * 1024 * 1024;

/// MICA carries a patch to the computer in one message of at most 4 MiB. The rest is for what else
/// the message holds.
const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024 - 64 * 1024;

const CONTEXT: usize = 3;

/// Most reads of a file that goes on changing under them.
const MAX_READS: usize = 5;

const MAX_ENTRIES: usize = 10_000;
const MAX_NAMES_BYTES: usize = 8 * 1024 * 1024;

/// Why an action on a file has no result.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The action failed and nothing was changed.
    #[error("{}", .0.reason().as_str_name())]
    Failed(kind::Failure),
    /// The arguments break the kind's rules; nothing was done.
    #[error("{0}")]
    Invalid(&'static str),
    /// Every read found the file changed, so there is no content of it to give.
    #[error("the file is changed all the time")]
    Changing,
    /// The computer gave no answer. A write or a removal may have happened.
    #[error(transparent)]
    Api(#[from] ApiError),
}

fn failed(reason: FailureReason) -> Error {
    Error::Failed(kind::Failure {
        reason: reason.into(),
        ..kind::Failure::default()
    })
}

fn other_content(digest: Vec<u8>) -> Error {
    Error::Failed(kind::Failure {
        reason: FailureReason::OtherContent.into(),
        digest,
        ..kind::Failure::default()
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A file read whole, keeping only the part wanted.
struct Read {
    part: Vec<u8>,
    digest: Vec<u8>,
    size: u64,
}

impl Computer {
    fn resolve(&self, path: &str) -> Result<String, Error> {
        let whole = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("{}/{path}", self.folder().trim_end_matches('/'))
        };
        if path.is_empty() || whole.len() > MAX_PATH_BYTES || whole.contains('\0') {
            return Err(Error::Invalid("the path is empty or too long"));
        }
        // By the names alone: where links lead is looked at on the computer.
        if let Some(within) = self.within()
            && !parts(&whole).starts_with(&parts(within))
        {
            return Err(failed(FailureReason::NoRight));
        }
        if whole == "/" {
            return Ok(whole);
        }
        if whole[1..]
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(Error::Invalid("the path has an empty, `.` or `..` part"));
        }
        Ok(whole)
    }

    /// Refuses a path that passes a symbolic link, saying where it leads. One that leads out of the
    /// folder of the file actions is refused as outside it.
    async fn no_link(&self, path: &str) -> Result<(), Error> {
        let within = self.within().unwrap_or_default();
        let said = self
            .script(include_str!("scripts/links.sh"), &[path, within])
            .await?;
        let said = said.strip_suffix('\n').unwrap_or(&said);
        match said.strip_prefix("link ") {
            Some(leads) if leads.len() > MAX_PATH_BYTES => {
                Err(ApiError::Broken("a link that leads to no path".into()).into())
            }
            Some(leads) => Err(Error::Failed(kind::Failure {
                reason: FailureReason::Link.into(),
                leads_to: leads.to_owned(),
                ..kind::Failure::default()
            })),
            None if said == "outside" => Err(failed(FailureReason::NoRight)),
            None if said.is_empty() => Ok(()),
            None => Err(ApiError::Broken(format!("a look for links said {:?}", clip(said))).into()),
        }
    }

    /// What a refusal of a file call means.
    async fn refusal(&self, path: &str, error: ApiError) -> Error {
        if error.is("file-not-found") {
            return failed(FailureReason::NotFound);
        }
        if error.is("file-too-large") {
            return failed(FailureReason::TooLarge);
        }
        let ApiError::Problem { detail, .. } = &error else {
            return error.into();
        };
        if let Err(link) = self.no_link(path).await {
            return link;
        }
        if detail.contains("not a directory") || detail.contains("not a regular file") {
            failed(FailureReason::WrongType)
        } else if detail.contains("ermission denied") {
            failed(FailureReason::NoRight)
        } else if detail.contains("No space") || detail.contains("no space") {
            failed(FailureReason::NoRoom)
        } else {
            error.into()
        }
    }

    async fn contents(&self, path: &str, offset: u64, most: u64) -> Result<Read, Error> {
        let mut hash = Sha256::new();
        let mut part = Vec::new();
        let mut size = 0u64;
        let taken = self
            .api
            .read(path, |chunk: Bytes| {
                hash.update(&chunk);
                let end = size + chunk.len() as u64;
                let from = offset.max(size);
                let to = offset.saturating_add(most).min(end);
                if from < to {
                    // Both are within the chunk, so they fit a usize.
                    let range = (from - size) as usize..(to - size) as usize;
                    part.extend_from_slice(&chunk[range]);
                }
                size = end;
            })
            .await;
        match taken {
            Ok(()) => Ok(Read {
                part,
                digest: hash.finalize().to_vec(),
                size,
            }),
            Err(error) => Err(self.refusal(path, error).await),
        }
    }

    /// Reads until the file has afterwards the digest of the bytes read: a change that began during
    /// a read is not taken for the file.
    // MICA's read does not say that the file changed under it (garamsh/mica#1503). Once it does,
    // this second look goes.
    async fn steady(&self, path: &str, offset: u64, most: u64) -> Result<Read, Error> {
        for _ in 0..MAX_READS {
            let found = self.contents(path, offset, most).await?;
            let script = include_str!("scripts/sum.sh");
            let said = self.script(script, &[path]).await?;
            let now = match said.trim() {
                // The node API reads files that the user of an `exec` cannot.
                "unreadable" => self.contents(path, 0, 0).await?.digest,
                digest => guest::digest(digest)?,
            };
            if now == found.digest {
                return Ok(found);
            }
        }
        Err(Error::Changing)
    }

    /// The action `read`: what its end says, and the content that it gives.
    pub async fn read(&self, read: &kind::Read) -> Result<(kind::ReadEnd, Bytes), Error> {
        let path = self.resolve(&read.path)?;
        let most = match read.max_bytes {
            0 => MAX_CONTENT_BYTES,
            most => most.min(MAX_CONTENT_BYTES),
        };
        let found = self.steady(&path, read.offset, most).await?;
        let end = kind::ReadEnd {
            digest: found.digest,
            size: found.size,
        };
        Ok((end, found.part.into()))
    }

    /// The action `write` of `content`, sent under `repeat_key`.
    pub async fn write(
        &self,
        repeat_key: &str,
        write: &kind::Write,
        content: Bytes,
    ) -> Result<kind::WriteEnd, Error> {
        let path = self.resolve(&write.path)?;
        if content.len() as u64 > MAX_CONTENT_BYTES {
            return Err(failed(FailureReason::TooLarge));
        }
        if Sha256::digest(&content)[..] != write.to[..] {
            return Err(Error::Invalid("`to` is not the digest of the content"));
        }
        match &write.from {
            Some(Before::Absent(true)) => self.write_new(repeat_key, &path, write, content).await,
            Some(Before::Digest(from)) => self.change(&path, from, write, content).await,
            Some(Before::Absent(false)) | None => Err(Error::Invalid("`from` is missing")),
        }
    }

    /// Writes under a temporary name, then links it to the real one.
    async fn write_new(
        &self,
        repeat_key: &str,
        path: &str,
        write: &kind::Write,
        content: Bytes,
    ) -> Result<kind::WriteEnd, Error> {
        if !is_key(repeat_key) {
            return Err(Error::Invalid("the repeat key is not one"));
        }
        let (folder, _) = path
            .rsplit_once('/')
            .filter(|(_, name)| !name.is_empty())
            .ok_or(Error::Invalid("the path names no file"))?;
        // Also the file's own name: a link there would read as the file it leads to.
        self.no_link(path).await?;
        let temporary = format!("{folder}/.adam-{repeat_key}.tmp");
        let note = self.note(repeat_key);
        let noted = [note.as_str(), temporary.as_str()];
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/note.sh")
        );
        let script = self.script(script, &noted);
        stop::at(Write::Note, script).await?;
        let written = self.api.write(&temporary, content, &self.owner);
        if let Err(error) = stop::at(Write::Content, written).await {
            return Err(self.refusal(&temporary, error).await);
        }
        let link = include_str!("scripts/link-new.sh");
        let within = self.within().unwrap_or_default();
        let names = [temporary.as_str(), path, note.as_str(), within];
        let said = stop::at(Write::Link, self.script(link, &names)).await?;
        match said.trim().split_once(' ') {
            None if said.trim() == "linked" => Ok(kind::WriteEnd { was_there: false }),
            None if said.trim() == "type" => Err(failed(FailureReason::WrongType)),
            // The folder of the file was swapped for a link since the check above.
            None if said.trim() == "outside" => Err(failed(FailureReason::NoRight)),
            // A link that appeared since the check above.
            None if said.trim() == "link" => {
                self.no_link(path).await?;
                Err(ApiError::Broken("a link came and went during a write".into()).into())
            }
            Some(("exists", digest)) => {
                let digest = guest::digest(digest)?;
                if digest[..] == write.to[..] {
                    Ok(kind::WriteEnd { was_there: true })
                } else {
                    Err(other_content(digest))
                }
            }
            _ => Err(ApiError::Broken(format!("a link said {:?}", clip(&said))).into()),
        }
    }

    /// Patches a file from the digest the brain saw.
    async fn change(
        &self,
        path: &str,
        from: &[u8],
        write: &kind::Write,
        content: Bytes,
    ) -> Result<kind::WriteEnd, Error> {
        let found = match self.contents(path, 0, MAX_CONTENT_BYTES).await {
            Err(Error::Failed(f)) if f.reason() == FailureReason::NotFound => {
                return Err(other_content(Vec::new()));
            }
            found => found?,
        };
        if found.digest[..] == write.to[..] {
            return Ok(kind::WriteEnd { was_there: true });
        }
        if found.digest[..] != from[..] {
            return Err(other_content(found.digest));
        }
        if found.size > MAX_CONTENT_BYTES {
            return Err(failed(FailureReason::TooLarge));
        }
        let patch = replacement(&found.part, &content);
        if patch.len() > MAX_PATCH_BYTES {
            return Err(failed(FailureReason::TooLarge));
        }
        let base = format!("sha256:{}", hex(from));
        let expected = format!("sha256:{}", hex(&write.to));
        let patched = self.api.patch(path, &base, &expected, &patch);
        match stop::at(Write::Patch, patched).await {
            Ok(()) => Ok(kind::WriteEnd { was_there: false }),
            // It changed since it was read above.
            Err(error) if error.is("file-conflict") => {
                Err(other_content(self.contents(path, 0, 0).await?.digest))
            }
            Err(error) => Err(self.refusal(path, error).await),
        }
    }

    /// The action `remove`.
    pub async fn remove(&self, remove: &kind::Remove) -> Result<kind::RemoveEnd, Error> {
        let path = self.resolve(&remove.path)?;
        self.no_link(&path).await?;
        let script = include_str!("scripts/remove.sh");
        let digest = hex(&remove.digest);
        let within = self.within().unwrap_or_default();
        let named = [path.as_str(), digest.as_str(), within];
        let said = stop::at(Write::Remove, self.script(script, &named)).await?;
        match said.trim().split_once(' ') {
            Some(("other", digest)) => Err(other_content(guest::digest(digest)?)),
            _ => match said.trim() {
                "removed" => Ok(kind::RemoveEnd { was_gone: false }),
                "gone" => Ok(kind::RemoveEnd { was_gone: true }),
                "type" => Err(failed(FailureReason::WrongType)),
                "right" => Err(failed(FailureReason::NoRight)),
                _ => Err(ApiError::Broken(format!("a removal said {:?}", clip(&said))).into()),
            },
        }
    }

    /// The action `list`.
    pub async fn list(&self, list: &kind::List) -> Result<kind::ListEnd, Error> {
        let path = self.resolve(&list.path)?;
        self.no_link(&path).await?;
        let mut found = match self.api.list(&path).await {
            Ok(found) => found,
            Err(error) => return Err(self.refusal(&path, error).await),
        };
        found.sort_by(|a, b| a.path.cmp(&b.path));
        let total = found.len();
        let mut bytes = 0;
        let entries: Vec<kind::Entry> = found
            .into_iter()
            .take(MAX_ENTRIES)
            .take_while(|entry| {
                bytes += entry.path.len();
                bytes <= MAX_NAMES_BYTES
            })
            .map(|entry| {
                let r#type = match entry.kind {
                    EntryKind::File => EntryType::File,
                    EntryKind::Directory => EntryType::Folder,
                    EntryKind::Symlink => EntryType::Link,
                    EntryKind::Other => EntryType::Unspecified,
                };
                kind::Entry {
                    size: match entry.kind {
                        EntryKind::File => entry.size,
                        _ => 0,
                    },
                    path: entry.path,
                    r#type: r#type.into(),
                }
            })
            .collect();
        Ok(kind::ListEnd {
            cut: entries.len() < total,
            entries,
        })
    }

    /// The action `search`.
    pub async fn search(&self, search: &kind::Search) -> Result<kind::SearchEnd, Error> {
        let path = self.resolve(&search.path)?;
        self.no_link(&path).await?;
        let found = match self.api.search(&path, &search.pattern).await {
            Ok(found) => found,
            Err(error) => return Err(self.refusal(&path, error).await),
        };
        let below = format!("{}/", path.trim_end_matches('/'));
        let mut paths: Vec<String> = found
            .into_iter()
            .map(|p| p.strip_prefix(&below).map(str::to_owned).unwrap_or(p))
            .collect();
        paths.sort();
        let total = paths.len();
        let mut bytes = 0;
        paths.truncate(MAX_ENTRIES);
        paths.retain(|p| {
            bytes += p.len();
            bytes <= MAX_NAMES_BYTES
        });
        Ok(kind::SearchEnd {
            cut: paths.len() < total,
            paths,
        })
    }

    fn note(&self, repeat_key: &str) -> String {
        format!("{}/writes/{repeat_key}", self.state)
    }

    /// Removes what a write under this key may have left, once the key is settled or sent again.
    pub async fn forget_write(&self, repeat_key: &str) -> Result<(), Error> {
        if !is_key(repeat_key) {
            return Err(Error::Invalid("the repeat key is not one"));
        }
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/forget-write.sh")
        );
        let note = self.note(repeat_key);
        let arguments = [self.state.as_str(), self.mark(), &note, repeat_key];
        stop::at(Write::Forget, self.script(script, &arguments)).await?;
        Ok(())
    }
}

/// The names a path is made of, with `.` and `..` taken as they read.
fn parts(path: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            name => parts.push(name),
        }
    }
    parts
}

/// The unified diff from `old` to `new`: one hunk of the lines between the first and the last that
/// differ, so that a small change of a large file is small. It is made in one pass.
fn replacement(old: &[u8], new: &[u8]) -> Vec<u8> {
    let old: Vec<&[u8]> = old.split_inclusive(|b| *b == b'\n').collect();
    let new: Vec<&[u8]> = new.split_inclusive(|b| *b == b'\n').collect();
    let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let most = old.len().min(new.len()) - same;
    let ends = old.iter().rev().zip(new.iter().rev()).take(most);
    let same_after = ends.take_while(|(a, b)| a == b).count();
    // A few lines around the change say where it is.
    let first = same.saturating_sub(CONTEXT);
    let tail = same_after.min(CONTEXT);
    let (old_change, new_change) = (old.len() - same_after, new.len() - same_after);
    let range = |end: usize| {
        let count = end + tail - first;
        format!("{},{count}", first + usize::from(count > 0))
    };
    let header = format!(
        "--- original\n+++ modified\n@@ -{} +{} @@\n",
        range(old_change),
        range(new_change),
    );
    let mut diff = header.into_bytes();
    let parts = [
        (b' ', &old[first..same]),
        (b'-', &old[same..old_change]),
        (b'+', &new[same..new_change]),
        (b' ', &old[old_change..old_change + tail]),
    ];
    for (mark, lines) in parts {
        for line in lines {
            diff.push(mark);
            diff.extend_from_slice(line);
            if !line.ends_with(b"\n") {
                diff.extend_from_slice(b"\n\\ No newline at end of file\n");
            }
        }
    }
    diff
}

/// Whether a text can be a repeat key, and so a file name.
pub(crate) fn is_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::replacement;

    #[test]
    fn a_replacement_applies_and_holds_only_what_is_around_the_change() {
        let many: String = (0..1000).map(|n| format!("{n}\n")).collect();
        let cases = [
            ("", "a\n"),
            ("a\n", ""),
            ("a", "b"),
            ("a\nb", "a\nb\n"),
            ("a\nb\n", "a\nb"),
            ("a\na\na\n", "a\na\n"),
            ("a\na\n", "a\na\na\n"),
        ];
        let changed = [
            many.replacen("500\n", "x\n", 1),
            many.replacen("0\n", "", 1),
            many.replacen("999\n", "999\ny\n", 1),
            format!("z\n{many}"),
        ];
        let large = changed.iter().map(|new| (many.as_str(), new.as_str()));
        for (old, new) in cases.into_iter().chain(large) {
            let diff = replacement(old.as_bytes(), new.as_bytes());

            let patch = diffy::Patch::from_bytes(&diff).expect("a diff");
            let applied = diffy::apply_bytes(old.as_bytes(), &patch).expect("it applies");

            assert_eq!(applied, new.as_bytes(), "{old:.20?} to {new:.20?}");
            assert!(diff.len() < 200, "{}", diff.len());
        }
    }
}
