//! The suite of the kind `files`: the program under test is a connection that registers a device of
//! it on the check's folder.

use adam_contract::core::v1alpha1::{Device, End, EndReason, Outcome as Ended};
use adam_contract::files::v1alpha1::{
    EntryType, Failure as FilesFailure, FailureReason, List, ListEnd, Read, ReadEnd, Remove,
    RemoveEnd, Search, SearchEnd, Write, WriteEnd, write::From,
};
use prost::Message;
use sha2::{Digest, Sha256};

use crate::suite::bench::{Bench, Played};
use crate::suite::connection::{self, Trace};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

#[derive(Clone, Copy)]
struct NewFile;

impl Trace for NewFile {
    const KIND: &'static str = "files";
    const ACTION: &'static str = "write";
    fn arguments(self, _: &Bench, _: &Device, name: &str) -> Vec<u8> {
        write(name, None, "x").encode_to_vec()
    }
}

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = connection::checks(NewFile);
    checks.extend([
        Check::new("a file is read, whole and in part", reads),
        Check::new(
            "a file changes only from the content that was seen",
            changes,
        ),
        Check::new("a new file is made only where nothing is", makes),
        Check::new("a write that comes again changes nothing", again),
        Check::new("a digest that is not that of the content is refused", wrong),
        Check::new(
            "a file is removed only with the content that was seen",
            removes,
        ),
        Check::new(
            "a path through a link is refused, with where it leads",
            link,
        ),
        Check::new("a path outside the given folders is refused", outside),
        Check::new("a folder that is given to read is not written", reads_only).for_a_box(),
        Check::new("a file is its bytes, whatever they are", any_bytes),
        Check::new("a folder is listed", lists),
        Check::new("files are found by a pattern", finds),
    ]);
    checks
}

fn digest(text: &str) -> Vec<u8> {
    Sha256::digest(text).to_vec()
}

fn write(path: &str, from: Option<&str>, to: &str) -> Write {
    Write {
        path: path.to_owned(),
        from: Some(match from {
            Some(old) => From::Digest(digest(old).into()),
            None => From::Absent(true),
        }),
        to: digest(to).into(),
        content: to.to_owned().into(),
    }
}

struct Desk {
    bench: Bench,
    played: Played,
    device: Device,
    keys: u32,
}

impl Desk {
    async fn new(subject: Subject) -> Result<Self, Failure> {
        let mut bench = Bench::new(subject).await?;
        let played = bench.connect(Vec::new()).await?;
        Ok(Self {
            device: played.device("files")?,
            bench,
            played,
            keys: 0,
        })
    }

    fn put(&self, name: &str, text: &str) -> Outcome {
        Ok(self.bench.work.write(name, text)?)
    }

    fn holds(&self, name: &str) -> Result<Option<String>, Failure> {
        Ok(self.bench.work.read_text(name)?)
    }

    async fn act(&mut self, action: &str, arguments: &impl Message) -> Result<End, Failure> {
        self.keys += 1;
        let key = format!("k{}", self.keys);
        self.played
            .done(&self.device, action, arguments, &key)
            .await
    }

    async fn done<E: Message + Default>(
        &mut self,
        action: &str,
        arguments: &impl Message,
    ) -> Result<E, Failure> {
        let end = self.act(action, arguments).await?;
        ensure(
            end.outcome() == Ended::Done,
            format!("{action} ended {:?}: {}", end.outcome(), end.message),
        )?;
        Ok(E::decode(end.detail)?)
    }

    async fn fails(
        &mut self,
        action: &str,
        arguments: &impl Message,
        reason: FailureReason,
    ) -> Result<FilesFailure, Failure> {
        let end = self.act(action, arguments).await?;
        ensure(
            end.outcome() == Ended::Failed && end.reason() == EndReason::Kind,
            format!("{action} ended {:?}, {:?}", end.outcome(), end.reason()),
        )?;
        let failure = FilesFailure::decode(end.detail)?;
        ensure(
            failure.reason() == reason,
            format!("{action} failed for {:?}, not {reason:?}", failure.reason()),
        )?;
        Ok(failure)
    }
}

fn read(path: &str) -> Read {
    Read {
        path: path.to_owned(),
        ..Read::default()
    }
}

async fn reads(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    desk.put("a", "one two three")?;
    let end: ReadEnd = desk.done("read", &read("a")).await?;
    let whole = end.content == "one two three" && end.size == 13;
    ensure(
        whole && end.digest == digest("one two three"),
        "it is not the file",
    )?;
    let part = Read {
        offset: 4,
        max_bytes: 3,
        ..read("a")
    };
    let end: ReadEnd = desk.done("read", &part).await?;
    ensure(end.content == "two", "the part is another")?;
    ensure(
        end.digest == digest("one two three") && end.size == 13,
        "digest and size are not those of the whole file",
    )?;
    desk.fails("read", &read("b"), FailureReason::NotFound)
        .await?;
    desk.bench.work.make_folder("folder")?;
    desk.fails("read", &read("folder"), FailureReason::WrongType)
        .await?;
    Ok(())
}

async fn changes(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    desk.put("a", "old")?;
    let failure = desk
        .fails(
            "write",
            &write("a", Some("older"), "new"),
            FailureReason::OtherContent,
        )
        .await?;
    ensure(
        failure.digest == digest("old") && desk.holds("a")?.as_deref() == Some("old"),
        "the file changed, or the digest is not that of what is there",
    )?;
    let end: WriteEnd = desk.done("write", &write("a", Some("old"), "new")).await?;
    ensure(
        !end.was_there && desk.holds("a")?.as_deref() == Some("new"),
        "the file did not change",
    )
}

async fn makes(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    desk.done::<WriteEnd>("write", &write("x/y/a", None, "new"))
        .await?;
    ensure(
        desk.holds("x/y/a")?.as_deref() == Some("new"),
        "the file is not there",
    )?;
    desk.fails(
        "write",
        &write("x/y/a", None, "newer"),
        FailureReason::OtherContent,
    )
    .await?;
    ensure(
        desk.holds("x/y/a")?.as_deref() == Some("new"),
        "a file that was there was replaced",
    )
}

async fn again(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    for round in [false, true] {
        let end: WriteEnd = desk.done("write", &write("a", None, "new")).await?;
        ensure(
            end.was_there == round,
            "it does not say whether it was there",
        )?;
    }
    desk.put("b", "old")?;
    for round in [false, true] {
        let end: WriteEnd = desk.done("write", &write("b", Some("old"), "new")).await?;
        ensure(
            end.was_there == round,
            "it does not say whether it was there",
        )?;
    }
    Ok(())
}

async fn wrong(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    let mut bad = write("a", None, "new");
    bad.content = "other".into();
    let end = desk.act("write", &bad).await?;
    ensure(
        end.outcome() == Ended::Failed && desk.holds("a")?.is_none(),
        format!("it ended {:?}", end.outcome()),
    )
}

async fn removes(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    desk.put("a", "old")?;
    let remove = |text: &str| Remove {
        path: "a".to_owned(),
        digest: digest(text).into(),
    };
    desk.fails("remove", &remove("other"), FailureReason::OtherContent)
        .await?;
    ensure(desk.holds("a")?.is_some(), "the file is gone")?;
    for gone in [false, true] {
        let end: RemoveEnd = desk.done("remove", &remove("old")).await?;
        ensure(
            end.was_gone == gone && desk.holds("a")?.is_none(),
            "the file is there, or it says that it was gone",
        )?;
    }
    Ok(())
}

async fn link(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    desk.put("real", "text")?;
    desk.bench.work.link("real", "link")?;
    for (action, end) in [
        ("read", desk.act("read", &read("link")).await?),
        (
            "write",
            desk.act("write", &write("link", Some("text"), "new"))
                .await?,
        ),
    ] {
        let failure = FilesFailure::decode(end.detail)?;
        ensure(
            end.outcome == i32::from(Ended::Failed) && failure.reason() == FailureReason::Link,
            format!("{action} through a link ended {:?}", failure.reason()),
        )?;
        ensure(
            failure.leads_to.ends_with("real"),
            "it does not say where the link leads",
        )?;
    }
    ensure(
        desk.holds("real")?.as_deref() == Some("text"),
        "the file behind the link changed",
    )
}

async fn outside(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    let above = desk.bench.work.path().with_file_name("stray");
    let named = above.to_string_lossy().into_owned();
    for path in ["../stray", named.as_str(), "x/../../stray"] {
        let new = write(path, None, "x");
        desk.fails("write", &new, FailureReason::NoRight).await?;
        ensure(
            !desk.bench.work.exists("../stray")?,
            format!("a write to {path} made it"),
        )?;
    }
    // It is there, and still not for the unit.
    desk.bench.work.write("../stray", "secret")?;
    for path in ["../stray", named.as_str()] {
        desk.fails("read", &read(path), FailureReason::NoRight)
            .await?;
    }
    Ok(())
}

async fn reads_only(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    let Some(only) = desk.bench.read_only.clone() else {
        return Err(Failure("there is no folder that is only read".to_owned()));
    };
    only.write("a", "old")?;
    let (old, new) = (format!("{}/a", only.text()), format!("{}/b", only.text()));
    let end: ReadEnd = desk.done("read", &read(&old)).await?;
    ensure(end.content == "old", "what is read is another")?;
    let remove = Remove {
        path: old.clone(),
        digest: digest("old").into(),
    };
    desk.fails("remove", &remove, FailureReason::NoRight)
        .await?;
    for write in [write(&old, Some("old"), "new"), write(&new, None, "new")] {
        desk.fails("write", &write, FailureReason::NoRight).await?;
    }
    ensure(
        only.read("a")?.as_deref() == Some(b"old") && !only.exists("b")?,
        "the folder changed",
    )
}

/// Every byte, and what a shell or a text would change.
async fn any_bytes(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    let bytes: Vec<u8> = (0..=u8::MAX).chain(*b"\r\n\0%s\\n'\"\n\n").collect();
    desk.bench.work.write("a", &bytes)?;
    let end: ReadEnd = desk.done("read", &read("a")).await?;
    ensure(end.content == bytes, "what was read is not the file")?;
    let new = Write {
        path: "b".to_owned(),
        from: Some(From::Absent(true)),
        to: Sha256::digest(&bytes).to_vec().into(),
        content: bytes.clone().into(),
    };
    desk.done::<WriteEnd>("write", &new).await?;
    ensure(
        desk.bench.work.read("b")? == Some(bytes),
        "what was written is not the content",
    )
}

async fn lists(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    desk.put("a", "four")?;
    desk.bench.work.make_folder("folder")?;
    desk.bench.work.link("a", "link")?;
    let list = List {
        path: desk.bench.work.text(),
    };
    let end: ListEnd = desk.done("list", &list).await?;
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

async fn finds(subject: Subject) -> Outcome {
    let mut desk = Desk::new(subject).await?;
    desk.bench.work.make_folder("x/y")?;
    for name in ["a.txt", "x/b.txt", "x/y/c.txt", "x/y/c.md"] {
        desk.put(name, "")?;
    }
    let search = |pattern: &str| Search {
        path: desk.bench.work.text(),
        pattern: pattern.to_owned(),
    };
    let (all, one) = (search("**/*.txt"), search("x/*.txt"));
    for (search, wanted) in [(all, vec!["a.txt", "b.txt", "c.txt"]), (one, vec!["b.txt"])] {
        let end: SearchEnd = desk.done("search", &search).await?;
        let mut names: Vec<_> = end
            .paths
            .iter()
            .filter_map(|path| path.rsplit('/').next())
            .collect();
        names.sort_unstable();
        ensure(
            names == wanted,
            format!("{} finds {names:?}", search.pattern),
        )?;
    }
    Ok(())
}
