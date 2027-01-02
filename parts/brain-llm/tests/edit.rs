//! What `edit` and `write` make of a file, and what the model is told of the change.

#![expect(clippy::unwrap_used, reason = "a fake fails its test by a panic")]

mod driver;

use adam_brain_llm::mind::{Effect, Event, News};
use adam_sdk::end::Outcome;
use adam_sdk::kinds::files;
use bytes::Bytes;

use driver::*;

const DIGEST: [u8; 32] = [7; 32];
const PATH: &str = "/work/f";

/// The intent that was sent last: its key, its action and its arguments.
fn last_sent(d: &Driver) -> (String, String, Vec<u8>) {
    let sent = d.log.iter().rev().find_map(|effect| match effect {
        Effect::Send(intent) => Some(intent),
        _ => None,
    });
    let sent = sent.unwrap();
    (sent.key.clone(), sent.action.clone(), sent.args.clone())
}

fn ended(d: &mut Driver, outcome: Outcome, detail: Bytes) {
    let (key, _, _) = last_sent(d);
    d.ev(Event::Acted {
        key,
        news: News::Ended {
            outcome,
            text: String::new(),
            detail: detail.to_vec(),
            trusted: false,
        },
    });
}

/// Answers the read that was sent with `data`.
fn holds(d: &mut Driver, digest: [u8; 32], data: &str) {
    assert_eq!(last_sent(d).1, files::READ);
    let content = files::Content {
        content: Bytes::copy_from_slice(data.as_bytes()),
        digest: Bytes::copy_from_slice(&digest),
        size: data.len() as u64,
    };
    ended(d, Outcome::Done, content.encode());
}

fn written(d: &Driver) -> files::Write {
    let (_, action, args) = last_sent(d);
    assert_eq!(action, files::WRITE);
    files::Write::decode(&args).unwrap()
}

fn called(name: &str, input: &str) -> Driver {
    let mut d = Driver::new();
    d.words(1, "go");
    d.answers("", &[(name, input)]);
    d
}

/// A driver whose model has read the file and now calls `name`.
fn after_a_read(data: &str, name: &str, input: &str) -> Driver {
    let mut d = called("read", r#"{"path":"/work/f"}"#);
    holds(&mut d, DIGEST, data);
    d.answers("", &[(name, input)]);
    d
}

fn edit(old: &str, new: &str, all: bool) -> String {
    serde_json::json!({"path": PATH, "old": old, "new": new, "all": all}).to_string()
}

fn write(content: &str) -> String {
    serde_json::json!({"path": PATH, "content": content}).to_string()
}

#[test]
fn an_edit_changes_what_it_names_and_keeps_the_rest() {
    // The file, the edit, the file after it and what the model is told.
    let rows = [
        (
            "\ta\n\tb\n",
            edit("\tb", "\tc", false),
            "\ta\n\tc\n",
            "-\tb\n+\tc\n",
        ),
        (
            "a\r\nb\r\n",
            edit("a\nb", "a\nc", false),
            "a\r\nc\r\n",
            "line 2\n-b\n+c\n",
        ),
        ("a\nb", edit("b", "c", false), "a\nc", "line 2\n-b\n+c\n"),
        ("x\nm\nx", edit("x", "y", true), "y\nm\ny", "line 1\n-x\n"),
    ];
    for (file, call, after, told) in rows {
        let mut d = called("edit", &call);
        holds(&mut d, DIGEST, file);
        let write = written(&d);
        assert_eq!(write.content, after.as_bytes(), "{call}");
        assert_eq!(write.from, Some(DIGEST), "{call}");
        ended(&mut d, Outcome::Done, Bytes::new());
        let (said, failed) = last_result(&d);
        assert!(!failed && said.contains(told), "{call}: {said}");
    }
}

#[test]
fn an_edit_that_cannot_be_placed_writes_nothing_and_says_where_to_look() {
    let rows = [
        // Spaces count, and the nearest lines are shown with their numbers.
        ("a\n\tb\n", "    b", "2: \tb"),
        ("x\nm\nx", "x", "2 times, at lines 1, 3"),
    ];
    for (file, old, told) in rows {
        let mut d = called("edit", &edit(old, "y", false));
        holds(&mut d, DIGEST, file);
        assert_eq!(last_sent(&d).1, files::READ);
        let (said, failed) = last_result(&d);
        assert!(failed && said.contains(told), "{old:?}: {said}");
    }
}

#[test]
fn a_write_over_a_file_that_was_read_keeps_its_line_endings() {
    let mut d = after_a_read("a\r\n", "write", &write("b\nc\n"));
    holds(&mut d, DIGEST, "a\r\n");
    let sent = written(&d);
    assert_eq!(sent.content, b"b\r\nc\r\n".as_slice());
    assert_eq!(sent.from, Some(DIGEST));
    ended(&mut d, Outcome::Done, Bytes::new());
    let (said, failed) = last_result(&d);
    assert!(!failed && said.contains("-a\n+b\n+c\n"), "{said}");
}

#[test]
fn a_write_makes_a_new_file_and_not_one_over_a_file_it_has_not_read() {
    let other = files::Reason::OtherContent(Bytes::copy_from_slice(&DIGEST));
    let rows = [
        (Outcome::Done, Bytes::new(), "created /work/f (1 lines)"),
        (Outcome::Failed, other.encode(), "you have not read it"),
        (
            Outcome::Failed,
            files::Reason::NoRight.encode(),
            "there is no right",
        ),
    ];
    for (outcome, detail, told) in rows {
        let mut d = called("write", &write("new"));
        assert_eq!(written(&d).from, None, "{told}");
        ended(&mut d, outcome, detail);
        let (said, failed) = last_result(&d);
        assert_eq!(failed, outcome == Outcome::Failed, "{said}");
        assert!(said.contains(told), "{said}");
    }
}

#[test]
fn a_write_over_a_file_that_is_gone_makes_it_anew() {
    let mut d = after_a_read("a", "write", &write("b"));
    ended(&mut d, Outcome::Failed, files::Reason::NotFound.encode());
    assert_eq!(written(&d).from, None);
    ended(&mut d, Outcome::Done, Bytes::new());
    let (said, failed) = last_result(&d);
    assert!(!failed && said.contains("created /work/f"), "{said}");
}

#[test]
fn a_file_that_changed_since_it_was_read_is_not_written_over() {
    let mut d = after_a_read("a", "write", &write("b"));
    holds(&mut d, [9; 32], "z");
    assert_eq!(last_sent(&d).1, files::READ);
    let (said, failed) = last_result(&d);
    assert!(failed && said.contains("changed meanwhile"), "{said}");
}

#[test]
fn a_path_through_a_link_is_named_with_where_it_leads() {
    let mut d = called("edit", &edit("a", "b", false));
    let link = files::Reason::Link("/elsewhere".into());
    ended(&mut d, Outcome::Failed, link.encode());
    let (said, failed) = last_result(&d);
    let told = "a symbolic link, which leads to /elsewhere";
    assert!(failed && said.contains(told), "{said}");
}

#[test]
fn the_lines_that_changed_are_told_by_a_brain_that_started_again() {
    let mut d = called("edit", &edit("a", "aa", false));
    holds(&mut d, DIGEST, "a");
    d.restart(config());
    ended(&mut d, Outcome::Done, Bytes::new());
    let (said, failed) = last_result(&d);
    assert!(!failed && said.contains("+aa"), "{said}");
}

#[test]
fn a_write_after_a_read_that_was_sent_again_has_a_key_of_its_own() {
    let mut d = called("edit", &edit("a", "b", false));
    let first = last_sent(&d).0;
    ended(&mut d, Outcome::Unknown, Bytes::new());
    let second = last_sent(&d).0;
    assert_ne!(first, second);
    holds(&mut d, DIGEST, "a");
    written(&d);
    let write = last_sent(&d).0;
    assert!(write != first && write != second, "{write}");
}
