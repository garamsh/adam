//! The tools `edit` and `write`: what they send, what they make of the file they read, and what the
//! model is told of the change.

use adam_sdk::end::Outcome;
use adam_sdk::kinds::files;
use bytes::Bytes;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{Again, Edit, Intent, State};

/// The largest file that is changed through a read.
const CHANGE_BYTES: u64 = 1_000_000;
/// The most characters of a diff or of the lines that are shown.
const SHOWN: usize = 8_000;

const UNREAD: &str = "the file is there and you have not read it. Read it first.";
const CHANGED: &str = "the file has changed meanwhile: read it before you change it";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WriteFile {
    path: String,
    content: String,
    #[serde(default)]
    device: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditFile {
    path: String,
    old: String,
    new: String,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    device: String,
}

/// The first action of an `edit` or a `write`.
pub(super) struct Change {
    pub device: String,
    pub action: &'static str,
    pub args: Bytes,
    pub writes: Option<(String, [u8; 32])>,
    pub edit: Option<Box<Edit>>,
    pub diff: Option<Box<str>>,
}

impl Change {
    /// What the call `name` sends first, or what the model is told when it cannot be one.
    pub(super) fn of(state: &State, name: &str, input: &str) -> Result<Self, String> {
        if name == "edit" {
            let edit: EditFile = super::tools::arguments(input)?;
            if edit.old.is_empty() {
                return Err("old must not be empty: use write for a new file".to_owned());
            }
            let wanted = Edit {
                path: edit.path,
                old: edit.old,
                new: edit.new,
                all: edit.all,
                seen: None,
            };
            return Ok(Self::read(edit.device, wanted));
        }
        let write: WriteFile = super::tools::arguments(input)?;
        // A file the model has seen is read first: the new content takes its line endings, and
        // the model gets the lines that differ.
        if let Some(&seen) = state.files.get(&write.path) {
            let wanted = Edit {
                path: write.path,
                old: String::new(),
                new: write.content,
                all: false,
                seen: Some(seen),
            };
            return Ok(Self::read(write.device, wanted));
        }
        let diff = diff(&write.path, None, &write.content);
        let (args, to) = whole(&write.path, None, write.content);
        Ok(Self {
            device: write.device,
            action: files::WRITE,
            args,
            writes: Some((write.path, to)),
            edit: None,
            diff: Some(diff.into()),
        })
    }

    fn read(device: String, edit: Edit) -> Self {
        let read = files::Read {
            path: edit.path.clone(),
            offset: 0,
            max_bytes: CHANGE_BYTES,
        };
        Self {
            device,
            action: files::READ,
            args: read.encode(),
            writes: None,
            edit: Some(Box::new(edit)),
            diff: None,
        }
    }
}

/// The arguments of a write of the whole of `content`, and the digest the file has then.
fn whole(path: &str, from: Option<[u8; 32]>, content: String) -> (Bytes, [u8; 32]) {
    let to: [u8; 32] = Sha256::digest(content.as_bytes()).into();
    let write = files::Write {
        path: path.to_owned(),
        from,
        to,
        content: Bytes::from(content),
    };
    (write.encode(), to)
}

/// The write that follows the read of a file that is to be changed, or what the model is told.
pub(super) fn edited(
    read: &Intent,
    edit: &Edit,
    detail: &[u8],
    key: String,
) -> Result<Intent, String> {
    let path = &edit.path;
    let content = files::Content::decode(detail).map_err(|_| "the result cannot be read")?;
    let digest = <[u8; 32]>::try_from(content.digest.as_ref());
    let digest = digest.map_err(|_| "the result cannot be read")?;
    if edit.seen.is_some_and(|seen| seen != digest) {
        return Err(format!("{path}: {CHANGED}"));
    }
    if content.content.len() as u64 != content.size {
        return Err(format!(
            "{path}: the file is too large to change this way: use a command"
        ));
    }
    let text = str::from_utf8(&content.content).ok();
    let new = match text {
        _ if edit.seen.is_some() => with_endings(text.unwrap_or_default(), &edit.new),
        Some(text) => replaced(text, edit).map_err(|why| format!("{path}: {why}"))?,
        None => return Err(format!("{path}: the file is not text")),
    };
    if new.len() > super::MOST_ARGUMENTS - path.len() - 1_000 {
        return Err(format!(
            "{path}: the file would be too large to write, {} bytes: use a command",
            new.len()
        ));
    }
    let diff = match text {
        Some(text) => diff(path, Some(text), &new),
        None => format!("wrote {path}"),
    };
    let (args, to) = whole(path, Some(digest), new);
    Ok(Intent {
        key,
        action: files::WRITE.to_owned(),
        args: args.to_vec(),
        writes: Some((path.clone(), to)),
        edit: None,
        diff: Some(diff.into()),
        again: Some(next_step(read)),
        ..read.clone()
    })
}

fn next_step(intent: &Intent) -> Box<Again> {
    let step = intent.again.as_ref().map_or(0, |again| again.step);
    Box::new(Again {
        step: step + 1,
        ..Again::default()
    })
}

/// The write of a new file, where the file that a `write` was to replace is not there any more.
pub(super) fn anew(intent: &Intent, outcome: Outcome, detail: &[u8]) -> Option<Intent> {
    let edit = intent.edit.as_ref().filter(|edit| edit.seen.is_some())?;
    if outcome != Outcome::Failed || files::Reason::decode(detail).ok()? != files::Reason::NotFound
    {
        return None;
    }
    let diff = diff(&edit.path, None, &edit.new);
    let (args, to) = whole(&edit.path, None, edit.new.clone());
    Some(Intent {
        action: files::WRITE.to_owned(),
        args: args.to_vec(),
        writes: Some((edit.path.clone(), to)),
        edit: None,
        diff: Some(diff.into()),
        again: Some(next_step(intent)),
        ..intent.clone()
    })
}

/// What the model is told of a write that is done.
pub(super) fn written(intent: &Intent) -> String {
    intent.diff.as_deref().unwrap_or("written").to_owned()
}

/// What the model is told of an action of a file that failed, or nothing for any other action.
pub(super) fn failed(intent: &Intent, detail: &[u8]) -> Option<String> {
    let (path, from) = match intent.action.as_str() {
        files::READ => (files::Read::decode(&intent.args).ok()?.path, None),
        files::WRITE => {
            let write = files::Write::decode(&intent.args).ok()?;
            (write.path, write.from)
        }
        _ => return None,
    };
    let why = match files::Reason::decode(detail).ok()? {
        files::Reason::Link(to) => format!("the path passes a symbolic link, which leads to {to}"),
        files::Reason::NotFound => "there is no such file".to_owned(),
        files::Reason::WrongType => "it is not a file".to_owned(),
        files::Reason::NoRight => "there is no right to do this".to_owned(),
        files::Reason::TooLarge => "the file is too large".to_owned(),
        files::Reason::NoRoom => "there is no room".to_owned(),
        files::Reason::OtherContent(_) if from.is_none() => UNREAD.to_owned(),
        files::Reason::OtherContent(_) => CHANGED.to_owned(),
        files::Reason::Unspecified => return None,
    };
    Some(format!("{path}: {why}"))
}

/// `text` with the line endings of a file that uses CRLF.
fn with_endings(file: &str, text: &str) -> String {
    if file.contains("\r\n") {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_owned()
    }
}

/// `file` with the old text replaced. Spaces count; only the line endings are the file's.
fn replaced(file: &str, edit: &Edit) -> Result<String, String> {
    let old = if file.contains(&edit.old) {
        edit.old.clone()
    } else {
        with_endings(file, &edit.old)
    };
    let lines: Vec<String> = file
        .match_indices(&old)
        .map(|(at, _)| (1 + file[..at].matches('\n').count()).to_string())
        .collect();
    match lines.len() {
        0 => Err(format!(
            "the old text is not in the file. The nearest lines are:\n{}",
            nearest(file, &old)
        )),
        found if found > 1 && !edit.all => Err(format!(
            "the old text is in the file {found} times, at lines {}. Give more of the text around the one you mean, or set all.",
            shortened(&lines.join(", "))
        )),
        _ => Ok(file.replace(&old, &with_endings(file, &edit.new))),
    }
}

/// The lines of the file that share the most with the first line of `old`, with their numbers.
fn nearest(file: &str, old: &str) -> String {
    let lines: Vec<&str> = file.lines().collect();
    let first = old.trim().lines().next().unwrap_or_default();
    let words: Vec<&str> = first.split_whitespace().collect();
    let score = |line: &str| {
        let shared = words.iter().filter(|word| line.contains(**word));
        shared.map(|word| word.len()).sum::<usize>()
    };
    let best = lines
        .iter()
        .enumerate()
        .rev()
        .max_by_key(|(_, line)| score(line))
        .map_or(0, |(at, _)| at);
    let shown = lines.iter().enumerate().skip(best.saturating_sub(2));
    let shown = shown.take_while(|(at, _)| *at <= best + 2);
    let text: String = shown
        .map(|(at, line)| format!("{}: {line}\n", at + 1))
        .collect();
    shortened(&text)
}

/// The lines that differ, without those that stay at the start and at the end.
fn diff(path: &str, old: Option<&str>, new: &str) -> String {
    let Some(old) = old else {
        return format!("created {path} ({} lines)", new.lines().count());
    };
    if old == new {
        return format!("{path} holds this content already");
    }
    let before: Vec<&str> = old.split('\n').collect();
    let after: Vec<&str> = new.split('\n').collect();
    let start = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let (before, after) = (&before[start..], &after[start..]);
    let ends = before.iter().rev().zip(after.iter().rev());
    let end = ends.take_while(|(a, b)| a == b).count();
    let mut text = format!("changed {path} at line {}\n", start + 1);
    for (mark, lines) in [('-', before), ('+', after)] {
        for line in &lines[..lines.len() - end] {
            let line = line.strip_suffix('\r').unwrap_or(line);
            text.push_str(&format!("{mark}{line}\n"));
        }
    }
    shortened(&text)
}

fn shortened(text: &str) -> String {
    match text.char_indices().nth(SHOWN) {
        Some((at, _)) => format!("{}\n[the rest is left out]", &text[..at]),
        None => text.to_owned(),
    }
}
