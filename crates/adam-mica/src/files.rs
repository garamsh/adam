//! The actions of the `files` kind.

use adam_contract::files::v1alpha1 as kind;
use adam_contract::files::v1alpha1::write::From as Before;
use adam_contract::files::v1alpha1::{EntryType, FailureReason};
use bytes::Bytes;
use sha2::{Digest as _, Sha256};

use crate::api::{ApiError, EntryKind, Exec};
use crate::computer::Computer;

/// Most content of one read or write. The patch of a write holds the old and the new content, and
/// MICA takes 16 MiB at most.
pub const MAX_CONTENT_BYTES: u64 = 2 * 1024 * 1024;

const MAX_ENTRIES: usize = 10_000;
const MAX_NAMES_BYTES: usize = 8 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 4096;

/// Why an action on a file has no result.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The action failed and nothing was changed.
    #[error("{}", .0.reason().as_str_name())]
    Failed(kind::Failure),
    /// The arguments break the kind's rules; nothing was done.
    #[error("{0}")]
    Invalid(&'static str),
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
        digest: digest.into(),
        ..kind::Failure::default()
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Result<Vec<u8>, ApiError> {
    let broken = || ApiError::Broken(format!("a digest {text:?}"));
    (0..text.len())
        .step_by(2)
        .map(|at| {
            let pair = text.get(at..at + 2).ok_or_else(broken)?;
            u8::from_str_radix(pair, 16).map_err(|_| broken())
        })
        .collect()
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

    async fn script(&self, script: &str, arguments: &[&str]) -> Result<String, Error> {
        let arguments = arguments.iter().map(|a| (*a).to_owned());
        let finished = self.api.run(&Exec::script(script, arguments)).await?;
        if finished.exit.code != 0 {
            let said = String::from_utf8_lossy(&finished.stderr);
            return Err(ApiError::Broken(format!("a script failed: {}", said.trim())).into());
        }
        Ok(String::from_utf8_lossy(&finished.stdout).into_owned())
    }

    /// Refuses a path that passes a symbolic link, saying where it leads.
    async fn no_link(&self, path: &str) -> Result<(), Error> {
        let leads = self
            .script(include_str!("scripts/links.sh"), &[path])
            .await?;
        let leads = leads.strip_suffix('\n').unwrap_or(&leads);
        if leads.is_empty() {
            return Ok(());
        }
        Err(Error::Failed(kind::Failure {
            reason: FailureReason::Link.into(),
            leads_to: leads.to_owned(),
            ..kind::Failure::default()
        }))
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

    /// The action `read`.
    pub async fn read(&self, read: &kind::Read) -> Result<kind::ReadEnd, Error> {
        let path = self.resolve(&read.path)?;
        let most = match read.max_bytes {
            0 => MAX_CONTENT_BYTES,
            most => most.min(MAX_CONTENT_BYTES),
        };
        let found = self.contents(&path, read.offset, most).await?;
        Ok(kind::ReadEnd {
            content: found.part.into(),
            digest: found.digest.into(),
            size: found.size,
        })
    }

    /// The action `write`, sent under `repeat_key`.
    pub async fn write(
        &self,
        repeat_key: &str,
        write: &kind::Write,
    ) -> Result<kind::WriteEnd, Error> {
        let path = self.resolve(&write.path)?;
        if write.content.len() as u64 > MAX_CONTENT_BYTES {
            return Err(failed(FailureReason::TooLarge));
        }
        if Sha256::digest(&write.content)[..] != write.to[..] {
            return Err(Error::Invalid("`to` is not the digest of the content"));
        }
        match &write.from {
            Some(Before::Absent(true)) => self.write_new(repeat_key, &path, write).await,
            Some(Before::Digest(from)) => self.change(&path, from, write).await,
            Some(Before::Absent(false)) | None => Err(Error::Invalid("`from` is missing")),
        }
    }

    /// Writes under a temporary name, then links it to the real one.
    async fn write_new(
        &self,
        repeat_key: &str,
        path: &str,
        write: &kind::Write,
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
        self.script(include_str!("scripts/note.sh"), &[&note, &temporary])
            .await?;
        let content = write.content.clone();
        if let Err(error) = self.api.write(&temporary, content, &self.owner).await {
            return Err(self.refusal(&temporary, error).await);
        }
        let link = include_str!("scripts/link-new.sh");
        let said = self.script(link, &[&temporary, path, &note]).await?;
        match said.trim().split_once(' ') {
            None if said.trim() == "linked" => Ok(kind::WriteEnd { was_there: false }),
            None if said.trim() == "type" => Err(failed(FailureReason::WrongType)),
            // A link that appeared since the check above.
            None if said.trim() == "link" => {
                self.no_link(path).await?;
                Err(ApiError::Broken("a link came and went during a write".into()).into())
            }
            Some(("exists", digest)) => {
                let digest = unhex(digest)?;
                if digest[..] == write.to[..] {
                    Ok(kind::WriteEnd { was_there: true })
                } else {
                    Err(other_content(digest))
                }
            }
            _ => Err(ApiError::Broken(format!("a link said {said:?}")).into()),
        }
    }

    /// Patches a file from the digest the brain saw.
    async fn change(
        &self,
        path: &str,
        from: &[u8],
        write: &kind::Write,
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
        let patch = replacement(&found.part, &write.content);
        let base = format!("sha256:{}", hex(from));
        let expected = format!("sha256:{}", hex(&write.to));
        match self.api.patch(path, &base, &expected, &patch).await {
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
        let said = self.script(script, &[&path, &hex(&remove.digest)]).await?;
        match said.trim().split_once(' ') {
            Some(("other", digest)) => Err(other_content(unhex(digest)?)),
            _ => match said.trim() {
                "removed" => Ok(kind::RemoveEnd { was_gone: false }),
                "gone" => Ok(kind::RemoveEnd { was_gone: true }),
                "type" => Err(failed(FailureReason::WrongType)),
                "right" => Err(failed(FailureReason::NoRight)),
                _ => Err(ApiError::Broken(format!("a removal said {said:?}")).into()),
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
        let script = r#"[ -e "$1" ] || exit 0; rm -f -- "$(cat "$1")" "$1""#;
        self.script(script, &[&self.note(repeat_key)]).await?;
        Ok(())
    }
}

/// A unified diff of one hunk that takes every old line away and puts every new one in. Finding a
/// smaller diff costs time quadratic in the lines, and the size bound holds without one.
fn replacement(old: &[u8], new: &[u8]) -> Vec<u8> {
    let lines = |of: &[u8]| of.split_inclusive(|b| *b == b'\n').count();
    let (before, after) = (lines(old), lines(new));
    let mut diff = format!(
        "--- original\n+++ modified\n@@ -{},{before} +{},{after} @@\n",
        before.min(1),
        after.min(1),
    )
    .into_bytes();
    for (mark, side) in [(b'-', old), (b'+', new)] {
        for line in side.split_inclusive(|b| *b == b'\n') {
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
fn is_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
