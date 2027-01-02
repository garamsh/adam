//! The kind `files` on real folders.

#![expect(
    clippy::unwrap_used,
    reason = "the desk of the tests is set up outside them"
)]

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use adam_sandbox::files::{Files, MAX_CONTENT, Refused, Root};
use adam_sdk::key::Key;
use adam_sdk::kinds::files::{Act, Done, EntryType, From, Reason};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

/// A unit with a folder `work`, a folder `shared` that is only read, and a folder beside them.
struct Desk {
    _top: TempDir,
    work: PathBuf,
    shared: PathBuf,
    outside: PathBuf,
    files: Files,
}

fn desk() -> Desk {
    let top = tempfile::tempdir().unwrap();
    let at = |name: &str| {
        let path = top.path().canonicalize().unwrap().join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    let (work, shared, outside) = (at("work"), at("shared"), at("work-beside"));
    fs::write(outside.join("f"), "there").unwrap();
    let root = |path: &Path, writable| Root {
        path: text(path),
        writable,
    };
    let files = Files::new(text(&work), vec![root(&work, true), root(&shared, false)]);
    Desk {
        _top: top,
        work,
        shared,
        outside,
        files,
    }
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn digest(content: &str) -> bytes::Bytes {
    Sha256::digest(content).to_vec().into()
}

fn write(path: &str, from: From, content: &str) -> Act {
    Act::Write {
        path: path.to_owned(),
        from,
        to: digest(content),
        content: content.to_owned().into(),
    }
}

fn read(path: &str) -> Act {
    Act::Read {
        path: path.to_owned(),
        offset: 0,
        max_bytes: 0,
    }
}

/// One action of each type on a path.
fn every(path: &str) -> [Act; 5] {
    let path = path.to_owned();
    [
        read(&path),
        write(&path, From::Absent, "mine"),
        Act::Remove {
            path: path.clone(),
            digest: digest("there"),
        },
        Act::List { path: path.clone() },
        Act::Search {
            path,
            pattern: "**".to_owned(),
        },
    ]
}

impl Desk {
    fn act(&self, act: &Act) -> Result<Done, Refused> {
        self.files.act(&key("k"), act)
    }

    fn reason(&self, act: &Act) -> Reason {
        match self.act(act) {
            Err(Refused::Failed { reason, .. }) => reason,
            other => panic!("{act:?}: {other:?}"),
        }
    }
}

fn key(text: &str) -> Key {
    text.parse().unwrap()
}

#[test]
fn nothing_outside_the_folders_is_reached() {
    let desk = desk();
    let paths = [
        text(&desk.outside.join("f")),
        text(&desk.outside),
        "/".to_owned(),
        "../work-beside/f".to_owned(),
        format!("{}/../work-beside/f", text(&desk.work)),
        "./f".to_owned(),
        format!("{}/a\0b", text(&desk.work)),
    ];
    for path in paths {
        for act in every(&path) {
            assert_eq!(desk.reason(&act), Reason::NoRight, "{act:?}");
        }
    }
    assert_eq!(fs::read(desk.outside.join("f")).unwrap(), b"there");
}

#[test]
fn no_link_is_passed_and_the_failure_says_where_it_leads() {
    let desk = desk();
    let outside = text(&desk.outside);
    fs::create_dir(desk.work.join("in")).unwrap();
    for (name, to) in [
        ("out-folder", outside.clone()),
        ("out-file", format!("{outside}/f")),
        ("up", "../work-beside".to_owned()),
        ("in/deep", "../../work-beside".to_owned()),
    ] {
        symlink(to, desk.work.join(name)).unwrap();
    }
    for (path, leads_to) in [
        ("out-folder/f", outside.clone()),
        ("out-folder", outside.clone()),
        ("out-file", format!("{outside}/f")),
        ("up/f", outside.clone()),
        ("in/deep/new/f", outside.clone()),
    ] {
        for act in every(path) {
            assert_eq!(desk.reason(&act), Reason::Link(leads_to.clone()), "{act:?}");
        }
    }
    let found = desk.act(&every(".")[4].clone());
    assert!(found.is_err(), "`.` is no path");
    let found = desk.act(&Act::Search {
        path: text(&desk.work),
        pattern: "**".to_owned(),
    });
    assert_eq!(
        found,
        Ok(Done::Search {
            paths: Vec::new(),
            cut: false
        })
    );
    assert_eq!(fs::read(desk.outside.join("f")).unwrap(), b"there");
}

#[test]
fn a_link_that_is_made_during_the_work_is_not_passed() {
    let desk = desk();
    let (real, link, at) = (
        desk.work.join("real"),
        desk.work.join("link"),
        desk.work.join("at"),
    );
    fs::create_dir(&at).unwrap();
    symlink(&desk.outside, &link).unwrap();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        // A command that puts the link and the folder at the same name in turns.
        scope.spawn(|| {
            let put = |name: &Path| {
                while fs::rename(name, &at).is_err() {
                    let _ = fs::remove_dir_all(&at);
                }
            };
            while !stop.load(Ordering::Relaxed) {
                let _ = fs::rename(&at, &real);
                put(&link);
                let _ = fs::rename(&at, &link);
                put(&real);
            }
        });
        for _ in 0..2000 {
            let _ = desk.act(&write("at/f", From::Absent, "mine"));
            if let Ok(Done::Read { content, .. }) = desk.act(&read("at/f")) {
                assert_ne!(&content[..], b"there");
            }
        }
        stop.store(true, Ordering::Relaxed);
    });
    assert_eq!(fs::read(desk.outside.join("f")).unwrap(), b"there");
}

#[test]
fn a_folder_that_is_only_read_is_not_changed() {
    let desk = desk();
    fs::write(desk.shared.join("f"), "there").unwrap();
    let path = text(&desk.shared.join("f"));
    assert!(desk.act(&read(&path)).is_ok());
    for act in &every(&path)[1..3] {
        assert_eq!(desk.reason(act), Reason::NoRight);
    }
    assert_eq!(fs::read(path).unwrap(), b"there");
}

#[test]
fn a_write_goes_from_the_content_that_was_named_to_the_new_one() {
    let desk = desk();
    let done = |was_there| Ok(Done::Write { was_there });
    let first = write("new/folder/f", From::Absent, "one");
    assert_eq!(desk.act(&first), done(false));
    assert_eq!(desk.act(&first), done(true), "it comes again");
    let file = desk.work.join("new/folder/f");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();

    let stale = write("new/folder/f", From::Digest(digest("gone")), "two");
    assert_eq!(desk.reason(&stale), Reason::OtherContent(digest("one")));
    assert_eq!(
        desk.reason(&write("new/folder/f", From::Absent, "two")),
        Reason::OtherContent(digest("one"))
    );
    assert_eq!(fs::read(&file).unwrap(), b"one");

    let next = write("new/folder/f", From::Digest(digest("one")), "two");
    assert_eq!(desk.act(&next), done(false));
    assert_eq!(fs::read(&file).unwrap(), b"two");
    let mode = fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o750, "the rights stay");
    let left = fs::read_dir(file.parent().unwrap()).unwrap().count();
    assert_eq!(left, 1, "nothing is left beside the file");
}

#[test]
fn a_write_takes_up_what_a_crash_left() {
    let desk = desk();
    // What a write that was killed leaves, here a link that leads outside.
    symlink(desk.outside.join("f"), desk.work.join(".adam-k")).unwrap();
    assert!(desk.act(&write("f", From::Absent, "mine")).is_ok());
    assert_eq!(fs::read(desk.work.join("f")).unwrap(), b"mine");
    assert_eq!(fs::read(desk.outside.join("f")).unwrap(), b"there");
    assert!(!desk.work.join(".adam-k").exists());
}

#[test]
fn a_write_that_is_not_whole_changes_nothing() {
    let desk = desk();
    let cut = Act::Write {
        path: "f".to_owned(),
        from: From::Absent,
        to: digest("the whole content"),
        content: "the whole".into(),
    };
    assert!(matches!(desk.act(&cut), Err(Refused::Invalid(_))));
    let unsaid = write("f", From::Unsaid, "mine");
    assert!(matches!(desk.act(&unsaid), Err(Refused::Invalid(_))));
    assert!(!desk.work.join("f").exists());
}

#[test]
fn a_write_does_not_replace_what_came_meanwhile() {
    let desk = desk();
    let file = desk.work.join("f");
    for _ in 0..50 {
        let _ = fs::remove_file(&file);
        let made = thread::scope(|scope| {
            let other = scope.spawn(|| fs::File::create_new(&file).is_ok());
            let mine = desk.act(&write("f", From::Absent, "mine")).is_ok();
            (other.join().unwrap(), mine)
        });
        assert_ne!(
            made,
            (true, true),
            "a file that another had made was replaced"
        );
    }
}

#[test]
fn a_file_is_removed_only_at_the_digest_that_was_seen() {
    let desk = desk();
    fs::write(desk.work.join("f"), "there").unwrap();
    let remove = |content| Act::Remove {
        path: "f".to_owned(),
        digest: digest(content),
    };
    assert_eq!(
        desk.reason(&remove("other")),
        Reason::OtherContent(digest("there"))
    );
    assert_eq!(
        desk.act(&remove("there")),
        Ok(Done::Remove { was_gone: false })
    );
    assert_eq!(
        desk.act(&remove("there")),
        Ok(Done::Remove { was_gone: true })
    );
}

#[test]
fn a_read_gives_a_part_and_the_digest_of_the_whole() {
    let desk = desk();
    fs::write(desk.work.join("f"), "0123456789").unwrap();
    let part = Act::Read {
        path: "f".to_owned(),
        offset: 3,
        max_bytes: 4,
    };
    let expected = Done::Read {
        content: "3456".into(),
        digest: digest("0123456789"),
        size: 10,
    };
    assert_eq!(desk.act(&part), Ok(expected));
    assert_eq!(desk.reason(&read("none")), Reason::NotFound);
    assert_eq!(desk.reason(&read(&text(&desk.work))), Reason::WrongType);
}

#[test]
fn a_list_and_a_search_come_sorted() {
    let desk = desk();
    fs::create_dir(desk.work.join("a")).unwrap();
    for name in ["a/x", "a.txt", "b"] {
        fs::write(desk.work.join(name), "12").unwrap();
    }
    let Ok(Done::List { entries, cut }) = desk.act(&Act::List {
        path: text(&desk.work),
    }) else {
        panic!("no list");
    };
    let listed: Vec<_> = entries
        .iter()
        .map(|entry| (entry.path.rsplit('/').next().unwrap(), entry.entry_type))
        .collect();
    let (file, folder) = (EntryType::File, EntryType::Folder);
    assert_eq!(listed, [("a", folder), ("a.txt", file), ("b", file)]);
    assert!(!cut);
    let found = desk.act(&Act::Search {
        path: text(&desk.work),
        pattern: "**".to_owned(),
    });
    let paths = ["a.txt", "a/x", "b"].map(str::to_owned).to_vec();
    assert_eq!(found, Ok(Done::Search { paths, cut: false }));
}

#[test]
fn a_change_that_comes_while_a_write_is_under_way_is_not_lost() {
    let desk = desk();
    let content = "x".repeat(usize::try_from(MAX_CONTENT).unwrap());
    let (path, beside) = (desk.work.join("f"), desk.work.join(".adam-k"));
    let mut came = 0;
    for _ in 0..20 {
        fs::write(&path, "one").unwrap();
        thread::scope(|scope| {
            let other = scope.spawn(|| {
                let began = Instant::now();
                while fs::metadata(&beside).is_err() {
                    if began.elapsed() > Duration::from_secs(5) {
                        return false;
                    }
                }
                fs::write(&path, "command").unwrap();
                // The new content is not whole yet, so the change came before the last look.
                fs::metadata(&beside).is_ok_and(|info| info.len() < MAX_CONTENT)
            });
            let done = desk.act(&write("f", From::Digest(digest("one")), &content));
            if other.join().unwrap() {
                came += 1;
                assert!(done.is_err(), "{done:?}");
                assert_eq!(fs::read_to_string(&path).unwrap(), "command");
            }
        });
    }
    assert_ne!(came, 0);
}

#[test]
fn nothing_is_said_of_what_is_in_a_folder_that_is_closed() {
    let desk = desk();
    let closed = desk.work.join("closed");
    fs::create_dir_all(closed.join("in")).unwrap();
    fs::write(closed.join("f"), "there").unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    // Rights do not close a folder to root.
    if fs::read_dir(&closed).is_err() {
        for path in ["closed/f", "closed/none", "closed/in/none"] {
            for act in every(path) {
                assert_eq!(desk.reason(&act), Reason::NoRight, "{act:?}");
            }
        }
    }
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_list_and_a_search_are_cut() {
    let desk = desk();
    let many = desk.work.join("many");
    fs::create_dir(&many).unwrap();
    for n in 0..=10_000 {
        fs::File::create(many.join(format!("{n:05}"))).unwrap();
    }
    let list = Act::List {
        path: "many".to_owned(),
    };
    let search = Act::Search {
        path: "many".to_owned(),
        pattern: "*".to_owned(),
    };
    let Ok(Done::List { entries, cut }) = desk.act(&list) else {
        panic!("no list");
    };
    assert_eq!((entries.len(), cut), (10_000, true));
    let Ok(Done::Search { paths, cut }) = desk.act(&search) else {
        panic!("no search");
    };
    assert_eq!((paths.len(), cut), (10_000, true));
    assert_eq!(paths.last().unwrap(), "09999");
    fs::remove_file(many.join("10000")).unwrap();
    assert!(matches!(
        desk.act(&search),
        Ok(Done::Search { cut: false, .. })
    ));
}
