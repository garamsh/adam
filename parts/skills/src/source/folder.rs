//! A folder of skills in the shape that is widely used: `<id>/SKILL.md`, whose front matter says
//! `name` and `description`. A link that leads out of the folder is not followed.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};

use adam_kinds::skills::{ReadEnd, ReadFailureReason, Skill, SkillList};
use saphyr_parser::{Event, Parser};

use super::{Failed, Fit, MAX_ID, MAX_NAME, MAX_SUMMARY, MAX_TEXT, MAX_UNREAD, cut};

const FILE: &str = "SKILL.md";
/// Most entries of the folder that are looked at.
const MAX_ENTRIES: usize = 4096;

#[derive(Clone, Debug)]
pub(crate) struct Folder {
    root: PathBuf,
}

/// Why an id has no text.
#[derive(Debug)]
enum Missing {
    /// No skill has this id.
    None,
    Unread(String),
}

impl From<io::Error> for Missing {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory => Self::None,
            kind => Self::Unread(format!("it cannot be read: {kind}")),
        }
    }
}

/// One `SKILL.md` that was read.
struct Found {
    name: String,
    summary: String,
    text: String,
    dropped: u64,
}

impl Folder {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub(crate) fn list(&self) -> Result<SkillList, String> {
        let cannot = |error: io::Error| format!("the folder cannot be read: {}", error.kind());
        let root = fs::canonicalize(&self.root).map_err(cannot)?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&root).map_err(cannot)?.take(MAX_ENTRIES + 1) {
            names.push(entry.map_err(cannot)?.file_name());
        }
        let more = names.len() > MAX_ENTRIES;
        names.truncate(MAX_ENTRIES);
        names.sort();

        let mut fit = Fit::default();
        let mut unread = Vec::new();
        if more {
            unread.push(format!("only {MAX_ENTRIES} entries were looked at"));
        }
        for name in names {
            // A hidden entry is no skill.
            if name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let Some(id) = name.to_str().filter(|id| id.len() <= MAX_ID) else {
                unread.push("a folder's name is too long or no text".to_owned());
                continue;
            };
            let found = match find(&root, id) {
                Ok(found) => found,
                Err(Missing::None) => continue,
                Err(Missing::Unread(why)) => {
                    unread.push(format!("{id}: {why}"));
                    continue;
                }
            };
            let skill = Skill {
                id: id.to_owned(),
                name: found.name,
                summary: found.summary,
                from: "folder".to_owned(),
            };
            fit.take(skill);
        }
        let mut list = fit.list;
        cut(&unread.join("; "), MAX_UNREAD).clone_into(&mut list.unread);
        Ok(list)
    }

    pub(crate) fn read(&self, id: &str) -> Result<ReadEnd, Failed> {
        let found = match fs::canonicalize(&self.root) {
            // An id is one name in the folder and never a path.
            Ok(_) if id.starts_with('.') || id.contains(['/', '\0']) => Err(Missing::None),
            Ok(root) => find(&root, id),
            Err(error) => Err(Missing::Unread(format!(
                "the folder cannot be read: {}",
                error.kind()
            ))),
        };
        match found {
            Ok(found) => Ok(ReadEnd {
                name: found.name,
                text: found.text,
                dropped_bytes: found.dropped,
            }),
            Err(Missing::None) => Err(Failed {
                reason: ReadFailureReason::NoSkill,
                message: "there is no skill of that id".to_owned(),
            }),
            Err(Missing::Unread(message)) => Err(Failed {
                reason: ReadFailureReason::Unread,
                message,
            }),
        }
    }
}

fn find(root: &Path, id: &str) -> Result<Found, Missing> {
    let unread = |why: &str| Missing::Unread(why.to_owned());
    let path = fs::canonicalize(root.join(id).join(FILE))?;
    if !path.starts_with(root) {
        return Err(unread("a link leads out of the folder"));
    }
    // Opening what is no file, such as a pipe, could wait without end.
    if !fs::metadata(&path)?.is_file() {
        return Err(unread("SKILL.md is no file"));
    }
    let file = File::open(&path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    file.take(MAX_TEXT as u64).read_to_end(&mut bytes)?;
    let cut_off = size > bytes.len() as u64;
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let valid = error.utf8_error();
            // Only the character that the cut divided may be broken.
            if !cut_off || valid.error_len().is_some() {
                return Err(unread("SKILL.md is no UTF-8 text"));
            }
            let mut bytes = error.into_bytes();
            bytes.truncate(valid.valid_up_to());
            String::from_utf8(bytes).map_err(|_| unread("SKILL.md is no UTF-8 text"))?
        }
    };
    let (name, summary) = front_matter(&text).map_err(unread)?;
    Ok(Found {
        name: cut(&name, MAX_NAME).to_owned(),
        summary: cut(&summary, MAX_SUMMARY).to_owned(),
        dropped: size.saturating_sub(text.len() as u64),
        text,
    })
}

/// The `name` and the `description` of the YAML between the first two lines of `---`.
fn front_matter(text: &str) -> Result<(String, String), &'static str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    if lines.next().is_none_or(|first| first.trim_end() != "---") {
        return Err("it has no front matter");
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        yaml.push_str(line);
    }
    if !closed {
        return Err("its front matter does not end");
    }

    let mut events = Parser::new_from_str(&yaml);
    let (mut depth, mut key) = (0_u32, None);
    let (mut name, mut description) = (String::new(), String::new());
    while let Some(next) = events.next_event() {
        let (event, _) = next.map_err(|_| "its front matter is no YAML")?;
        match event {
            Event::MappingStart(..) | Event::SequenceStart(..) => {
                if depth == 1 {
                    key = None;
                }
                depth += 1;
            }
            Event::MappingEnd | Event::SequenceEnd => depth -= 1,
            Event::Alias(_) if depth == 1 => key = None,
            Event::Scalar(value, ..) if depth == 1 => match key.take() {
                None => key = Some(value.into_owned()),
                Some(key) if key == "name" => value.trim().clone_into(&mut name),
                Some(key) if key == "description" => value.trim().clone_into(&mut description),
                Some(_) => {}
            },
            _ => {}
        }
    }
    if name.is_empty() || description.is_empty() {
        return Err("its front matter lacks name or description");
    }
    Ok((name, description))
}

#[cfg(test)]
mod tests;
