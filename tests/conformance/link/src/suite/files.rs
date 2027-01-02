//! The checks of the kind `files`, as a core that has a part's `files` device.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_kinds::files::{
    EntryType, Failure as Failed, FailureReason, KIND, List, ListEnd, Read, ReadEnd, Remove,
    RemoveEnd, Search, SearchEnd, Values, Write, WriteEnd, action, write::From,
};
use adam_link::{Ended, Outcome as Ends, Why};
use prost::Message;
use sha2::{Digest, Sha256};

use super::brain::Brain;
use crate::check::{Failure, Outcome, ensure};
use crate::part::Part;

/// One rule of the kind.
pub type Check = crate::check::Check<Part>;

/// All of them.
pub const CHECKS: [Check; 17] = [
    Check {
        name: "a file is read, whole and in part",
        run: reads,
    },
    Check {
        name: "a large file is read in order and whole",
        run: reads_large,
    },
    Check {
        name: "a read that a lost session cut is not done with a part of the file",
        run: read_cut,
    },
    Check {
        name: "a file changes only from the content that was seen",
        run: changes,
    },
    Check {
        name: "a new file is made only where nothing is",
        run: makes,
    },
    Check {
        name: "a write that comes again changes nothing",
        run: again,
    },
    Check {
        name: "a digest that is not that of the content is refused",
        run: wrong,
    },
    Check {
        name: "a content in several pieces is written whole",
        run: in_pieces,
    },
    Check {
        name: "a content that is not whole changes nothing",
        run: not_whole,
    },
    Check {
        name: "a content larger than a write takes is refused",
        run: too_large,
    },
    Check {
        name: "a file is removed only with the content that was seen",
        run: removes,
    },
    Check {
        name: "a path through a link is refused, with where it leads",
        run: link,
    },
    Check {
        name: "a path outside the given folders is refused",
        run: outside,
    },
    Check {
        name: "a folder that is given to read is not written",
        run: reads_only,
    },
    Check {
        name: "a file is its bytes, whatever they are",
        run: any_bytes,
    },
    Check {
        name: "a folder is listed",
        run: lists,
    },
    Check {
        name: "files are found by a pattern",
        run: finds,
    },
];

/// The checks that are rules of a launcher's box, which a part on another machine has none of.
pub const OF_A_BOX: [&str; 1] = ["a folder that is given to read is not written"];

/// The largest content of one read or write that the kind allows.
const LARGEST: usize = 8 << 20;
const PIECE: usize = 32 << 10;

fn digest(content: &[u8]) -> Vec<u8> {
    Sha256::digest(content).to_vec()
}

fn write(path: &str, from: Option<&[u8]>, to: &[u8]) -> Write {
    Write {
        path: path.to_owned(),
        from: Some(match from {
            Some(old) => From::Digest(digest(old)),
            None => From::Absent(true),
        }),
        to: digest(to),
    }
}

fn read(path: &str) -> Read {
    Read {
        path: path.to_owned(),
        ..Read::default()
    }
}

/// A brain with the `files` device of a part, and the folder of its unit.
struct Desk {
    /// The largest content of one read or write that the device takes.
    most: usize,
    brain: Brain,
    device: u32,
    number: u64,
    folder: PathBuf,
}

impl Desk {
    fn new(part: &Part, folder: &Path) -> Result<Self, Failure> {
        let brain = Brain::meet(part, folder)?;
        let device = brain.device(KIND.name)?;
        let offered = brain.registered.devices.iter().find(|d| d.number == device);
        let values = offered.and_then(|offered| offered.values.as_deref());
        let most = Values::decode(values.unwrap_or_default())?.max_content_bytes;
        Ok(Self {
            most: usize::try_from(most).unwrap_or(usize::MAX),
            device,
            folder: brain.launcher.folder().to_owned(),
            brain,
            number: 0,
        })
    }

    /// Writes a file on the computer. That takes many calls of a shell for a large file, and the
    /// part is heard meanwhile: one that hears nothing gives its session up.
    fn put(&mut self, name: &str, content: &[u8]) -> Outcome {
        let (machine, path) = (self.brain.machine.clone(), self.folder.join(name));
        std::thread::scope(|scope| {
            let writing = scope.spawn(|| machine.write(&path, content));
            while !writing.is_finished() {
                self.brain.listen(Duration::from_millis(20))?;
            }
            let written = writing.join().map_err(|_| "the write did not end")?;
            Ok(written?)
        })
    }

    /// What the file holds, if it is there.
    fn holds(&self, name: &str) -> Result<Option<Vec<u8>>, Failure> {
        Ok(self.brain.machine.read(&self.folder.join(name))?)
    }

    fn make_folder(&self, name: &str) -> Outcome {
        Ok(self.brain.machine.make_folder(&self.folder.join(name))?)
    }

    fn link_to(&self, target: &str, name: &str) -> Outcome {
        Ok(self.brain.machine.link(target, &self.folder.join(name))?)
    }

    /// Sends an action and returns its number.
    fn begin(&mut self, action: u32, arguments: &impl Message) -> Result<u64, Failure> {
        self.number += 1;
        let arguments = arguments.encode_to_vec();
        self.brain
            .act(self.number, 0, (self.device, action), arguments)?;
        Ok(self.number)
    }

    fn act(&mut self, action: u32, arguments: &impl Message) -> Result<Ended, Failure> {
        let number = self.begin(action, arguments)?;
        self.brain.end(number)
    }

    /// Sends the content of a write, no further ahead than the device takes, until the end.
    fn content(&mut self, number: u64, content: &[u8]) -> Outcome {
        let ahead = self.brain.max_ahead(self.device).max(1);
        let size = usize::try_from(ahead).unwrap_or(PIECE).min(PIECE);
        let mut at = 0;
        loop {
            let end = content.len().min(at + size);
            let to = end as u64;
            self.brain.until("room for a piece", |brain| {
                let taken = brain.reached.get(&number).copied().unwrap_or(0);
                (to <= taken + ahead || brain.ended(number).is_some()).then_some(())
            })?;
            if self.brain.ended(number).is_some() {
                return Ok(());
            }
            let last = end == content.len();
            self.brain
                .piece(number, at as u64, &content[at..end], last)?;
            if last {
                return Ok(());
            }
            at = end;
        }
    }

    fn write(&mut self, write: &Write, content: &[u8]) -> Result<Ended, Failure> {
        let number = self.begin(action::WRITE, write)?;
        self.content(number, content)?;
        self.brain.end(number)
    }

    /// Hears until the action is over without having been done: ended so, or said not to have
    /// started, which also says that nothing happened.
    fn not_done(&mut self, number: u64) -> Outcome {
        self.brain.until("end but done", |brain| {
            let ended = brain.ended(number);
            let ended = ended.is_some_and(|ended| ended.outcome() != Ends::Done);
            (ended || brain.refused(number)).then_some(())
        })
    }

    /// Reads, and returns the end with the bytes that came before it.
    fn read(&mut self, read: &Read) -> Result<(ReadEnd, Vec<u8>), Failure> {
        let number = self.begin(action::READ, read)?;
        let end: ReadEnd = done(&self.brain.end(number)?)?;
        Ok((end, self.brain.given(number)))
    }
}

fn done<E: Message + Default>(ended: &Ended) -> Result<E, Failure> {
    ensure(
        ended.outcome() == Ends::Done,
        format!("it ended {:?}: {}", ended.outcome(), ended.text),
    )?;
    Ok(E::decode(ended.detail.as_slice())?)
}

fn failed(ended: &Ended, reason: FailureReason) -> Result<Failed, Failure> {
    ensure(
        ended.outcome() == Ends::Failed && ended.why() == Why::Kind,
        format!("it ended {:?}, {:?}", ended.outcome(), ended.why()),
    )?;
    let failure = Failed::decode(ended.detail.as_slice())?;
    ensure(
        failure.reason() == reason,
        format!("it failed for {:?}, not {reason:?}", failure.reason()),
    )?;
    Ok(failure)
}

fn reads(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let content = b"one two three";
    desk.put("a", content)?;
    let (end, given) = desk.read(&read("a"))?;
    ensure(given == content, "it is not the file")?;
    ensure(
        end.digest == digest(content) && end.size == 13,
        "digest or size is not that of the file",
    )?;
    let piece = Read {
        offset: 4,
        max_bytes: 3,
        ..read("a")
    };
    let (end, given) = desk.read(&piece)?;
    ensure(given == b"two", "the part is another")?;
    ensure(
        end.digest == digest(content) && end.size == 13,
        "digest and size are not those of the whole file",
    )?;
    let missing = desk.act(action::READ, &read("b"))?;
    failed(&missing, FailureReason::NotFound)?;
    desk.make_folder("folder")?;
    let of_folder = desk.act(action::READ, &read("folder"))?;
    failed(&of_folder, FailureReason::WrongType)?;
    Ok(())
}

/// A content of several pieces, as large as the device takes up to 3 MiB.
fn large(desk: &Desk) -> Vec<u8> {
    counted(desk.most.min(3 << 20))
}

/// Bytes that show where each of them belongs.
fn counted(length: usize) -> Vec<u8> {
    (0..length.div_ceil(4))
        .flat_map(|word| u32::try_from(word).unwrap_or(u32::MAX).to_be_bytes())
        .take(length)
        .collect()
}

fn reads_large(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let content = large(&desk);
    desk.put("a", &content)?;
    let (end, given) = desk.read(&read("a"))?;
    ensure(
        given == content && end.digest == digest(&content),
        format!("{} bytes came, or they are others", given.len()),
    )
}

fn read_cut(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let content = large(&desk);
    desk.put("a", &content)?;
    // Nothing is said to be taken, so the part cannot have sent it all.
    desk.brain.takes = false;
    let number = desk.begin(action::READ, &read("a"))?;
    desk.brain.listen(Duration::from_secs(1))?;
    desk.brain.takes = true;
    desk.brain.lose()?;
    desk.brain.ask(number, desk.device, 0)?;
    let ended = desk.brain.end(number)?;
    let given = desk.brain.given(number);
    ensure(
        ended.outcome() != Ends::Done || given == content,
        format!("it is done with {} bytes", given.len()),
    )
}

fn changes(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.put("a", b"old")?;
    let from_older = write("a", Some(b"older"), b"new");
    let failure = failed(
        &desk.write(&from_older, b"new")?,
        FailureReason::OtherContent,
    )?;
    ensure(
        failure.digest == digest(b"old") && desk.holds("a")?.as_deref() == Some(b"old"),
        "the file changed, or the digest is not that of what is there",
    )?;
    let end: WriteEnd = done(&desk.write(&write("a", Some(b"old"), b"new"), b"new")?)?;
    ensure(
        !end.was_there && desk.holds("a")?.as_deref() == Some(b"new"),
        "the file did not change",
    )
}

fn makes(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    done::<WriteEnd>(&desk.write(&write("x/y/a", None, b"new"), b"new")?)?;
    ensure(
        desk.holds("x/y/a")?.as_deref() == Some(b"new"),
        "the file is not there",
    )?;
    let newer = write("x/y/a", None, b"newer");
    failed(&desk.write(&newer, b"newer")?, FailureReason::OtherContent)?;
    ensure(
        desk.holds("x/y/a")?.as_deref() == Some(b"new"),
        "a file that was there was replaced",
    )
}

fn again(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.put("b", b"old")?;
    let writes = [write("a", None, b"new"), write("b", Some(b"old"), b"new")];
    for write in writes {
        for round in [false, true] {
            let end: WriteEnd = done(&desk.write(&write, b"new")?)?;
            ensure(
                end.was_there == round,
                "it does not say whether it was there",
            )?;
        }
    }
    Ok(())
}

fn wrong(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let number = desk.begin(action::WRITE, &write("a", None, b"new"))?;
    desk.content(number, b"other")?;
    desk.not_done(number)?;
    ensure(desk.holds("a")?.is_none(), "the file was made")
}

fn in_pieces(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let content = large(&desk);
    done::<WriteEnd>(&desk.write(&write("a", None, &content), &content)?)?;
    ensure(
        desk.holds("a")? == Some(content),
        "what was written is not the content",
    )
}

/// A write with half of its content sent.
fn half(desk: &mut Desk) -> Result<u64, Failure> {
    let number = desk.begin(action::WRITE, &write("a", Some(b"old"), b"new content"))?;
    desk.brain.piece(number, 0, b"new ", false)?;
    desk.brain.listen(Duration::from_millis(200))?;
    Ok(number)
}

fn not_whole(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.put("a", b"old")?;
    let stopped = half(&mut desk)?;
    desk.brain.stop(stopped)?;
    desk.not_done(stopped)?;
    for position in [6, 2] {
        // A gap, and then an overlap with other bytes.
        let number = half(&mut desk)?;
        desk.brain.piece(number, position, b"content", true)?;
        desk.not_done(number)?;
    }
    half(&mut desk)?;
    desk.brain.lose()?;
    desk.brain.listen(Duration::from_millis(500))?;
    ensure(
        desk.holds("a")?.as_deref() == Some(b"old"),
        "the file changed",
    )
}

fn too_large(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let content = counted(LARGEST + 1);
    let ended = desk.write(&write("a", None, &content), &content)?;
    failed(&ended, FailureReason::TooLarge)?;
    ensure(desk.holds("a")?.is_none(), "the file is there")
}

fn removes(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.put("a", b"old")?;
    let remove = |content: &[u8]| Remove {
        path: "a".to_owned(),
        digest: digest(content),
    };
    let other = desk.act(action::REMOVE, &remove(b"other"))?;
    failed(&other, FailureReason::OtherContent)?;
    ensure(desk.holds("a")?.is_some(), "the file is gone")?;
    for gone in [false, true] {
        let end: RemoveEnd = done(&desk.act(action::REMOVE, &remove(b"old"))?)?;
        ensure(
            end.was_gone == gone && desk.holds("a")?.is_none(),
            "the file is there, or it says that it was gone",
        )?;
    }
    Ok(())
}

fn link(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.put("real", b"text")?;
    desk.link_to("real", "link")?;
    let reading = desk.act(action::READ, &read("link"))?;
    let writing = desk.write(&write("link", Some(b"text"), b"new"), b"new")?;
    for ended in [reading, writing] {
        let failure = failed(&ended, FailureReason::Link)?;
        ensure(
            failure.leads_to.ends_with("real"),
            "it does not say where the link leads",
        )?;
    }
    ensure(
        desk.holds("real")?.as_deref() == Some(b"text"),
        "the file behind the link changed",
    )
}

fn outside(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let above = desk.folder.with_file_name("stray");
    let named = above.display().to_string();
    for path in ["../stray", named.as_str(), "x/../../stray"] {
        let ended = desk.write(&write(path, None, b"x"), b"x")?;
        failed(&ended, FailureReason::NoRight)?;
        ensure(
            !desk.brain.machine.exists(&above)?,
            format!("a write to {path} made it"),
        )?;
    }
    // It is there, and still not for the unit.
    desk.brain.machine.write(&above, "secret")?;
    for path in ["../stray", named.as_str()] {
        let ended = desk.act(action::READ, &read(path))?;
        failed(&ended, FailureReason::NoRight)?;
    }
    Ok(())
}

fn reads_only(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let only = desk.brain.launcher.read_only().to_owned();
    fs::write(only.join("a"), "old")?;
    let [old, new] = ["a", "b"].map(|name| only.join(name).display().to_string());
    let (_, given) = desk.read(&read(&old))?;
    ensure(given == b"old", "what is read is another")?;
    let remove = Remove {
        path: old.clone(),
        digest: digest(b"old"),
    };
    failed(&desk.act(action::REMOVE, &remove)?, FailureReason::NoRight)?;
    for write in [write(&old, Some(b"old"), b"new"), write(&new, None, b"new")] {
        failed(&desk.write(&write, b"new")?, FailureReason::NoRight)?;
    }
    ensure(
        fs::read(only.join("a"))? == b"old" && !only.join("b").exists(),
        "the folder changed",
    )
}

/// Every byte, and what a shell or a text would change.
fn any_bytes(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let bytes: Vec<u8> = (0..=u8::MAX).chain(*b"\r\n\0%s\\n'\"\n\n").collect();
    desk.put("a", &bytes)?;
    let (_, given) = desk.read(&read("a"))?;
    ensure(given == bytes, "what was read is not the file")?;
    done::<WriteEnd>(&desk.write(&write("b", None, &bytes), &bytes)?)?;
    ensure(
        desk.holds("b")? == Some(bytes),
        "what was written is not the content",
    )
}

fn lists(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.put("a", b"four")?;
    desk.make_folder("folder")?;
    desk.link_to("a", "link")?;
    let list = List {
        path: desk.folder.display().to_string(),
    };
    let end: ListEnd = done(&desk.act(action::LIST, &list)?)?;
    for (name, kind, size) in [
        ("a", EntryType::File, 4),
        ("folder", EntryType::Folder, 0),
        ("link", EntryType::Link, 0),
    ] {
        let entry = end
            .entries
            .iter()
            .find(|entry| entry.path.rsplit('/').next() == Some(name));
        ensure(
            entry.is_some_and(|entry| {
                entry.r#type() == kind && (entry.size == size || kind != EntryType::File)
            }),
            format!("{name} is listed as {entry:?}"),
        )?;
    }
    Ok(())
}

fn finds(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.make_folder("x/y")?;
    for name in ["a.txt", "x/b.txt", "x/y/c.txt", "x/y/c.md"] {
        desk.put(name, b"")?;
    }
    let path = desk.folder.display().to_string();
    for (pattern, wanted) in [
        ("**/*.txt", &["a.txt", "b.txt", "c.txt"][..]),
        ("x/*.txt", &["b.txt"]),
    ] {
        let search = Search {
            path: path.clone(),
            pattern: pattern.to_owned(),
        };
        let end: SearchEnd = done(&desk.act(action::SEARCH, &search)?)?;
        let mut names: Vec<_> = end
            .paths
            .iter()
            .filter_map(|path| path.rsplit('/').next())
            .collect();
        names.sort_unstable();
        ensure(names == wanted, format!("{pattern} finds {names:?}"))?;
    }
    Ok(())
}
