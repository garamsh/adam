//! What the disk keeps of commands.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use std::time::{Duration, SystemTime};

use adam_box::{Cause, Status};
use adam_launcher::{BoxName, CommandError, Commands, Layout};

const PREFIX: &str = "abcdefghijkl-";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn body() -> (tempfile::TempDir, Layout, Commands) {
    let folder = tempfile::tempdir().expect("a folder");
    let at = Layout::of(folder.path());
    for made in [at.boxes(), at.outputs(), at.forgotten()] {
        std::fs::create_dir_all(made).expect("the folders");
    }
    let commands = Commands::of(at.clone());
    (folder, at, commands)
}

/// Takes a name and settles it, so that it never starts.
fn settled(commands: &Commands, at: &Layout, key: &str, output: &[u8]) -> BoxName {
    let name = BoxName::new(key, 1).expect("a name");
    let record = commands.take(&name).expect("taken");
    record.settle(Cause::Asked, "asked").expect("settled");
    std::fs::write(at.outputs().join(name.output()), output).expect("an output");
    name
}

#[test]
fn only_a_name_of_a_box_is_one() {
    for (key, sending) in [("", 1), ("A", 1), ("a/b", 1), ("..", 1), ("a", 0)] {
        assert!(BoxName::new(key, sending).is_err(), "{key:?} {sending}");
    }
}

#[test]
fn a_forgotten_name_stays_taken_and_answers_until_it_is_old() {
    let (_folder, at, commands) = body();
    let name = settled(&commands, &at, "one", b"said");
    let now = SystemTime::now();

    commands.forget("one", now).expect("forgotten");
    assert!(!at.boxes().join("one").exists());
    assert!(matches!(commands.take(&name), Err(CommandError::Exists)));
    let state = commands
        .forgotten_state(&name)
        .expect("read")
        .expect("kept");
    assert!(matches!(
        state.status,
        Status::NotStarted {
            cause: Cause::Asked,
            ..
        }
    ));
    assert!(at.outputs().join(name.output()).exists());

    commands
        .drop_forgotten(now + 6 * DAY, 7 * DAY)
        .expect("looked");
    assert!(commands.is_forgotten("one"));
    commands
        .drop_forgotten(now + 7 * DAY, 7 * DAY)
        .expect("dropped");
    assert!(!commands.is_forgotten("one"));
    assert!(!at.outputs().join(name.output()).exists());
}

#[test]
fn an_action_that_may_still_start_is_not_forgotten() {
    let (_folder, _at, commands) = body();
    let name = BoxName::new("waits", 1).expect("a name");
    commands.take(&name).expect("taken");
    assert!(matches!(
        commands.forget("waits", SystemTime::now()),
        Err(CommandError::Running(_))
    ));
    assert!(!commands.is_forgotten("waits"));
}

#[test]
fn an_erased_conversation_leaves_nothing_and_takes_no_name() {
    let (_folder, at, commands) = body();
    let forgotten = settled(&commands, &at, &format!("{PREFIX}a"), b"a");
    commands
        .forget(forgotten.key(), SystemTime::now())
        .expect("forgotten");
    let kept = settled(&commands, &at, &format!("{PREFIX}b"), b"b");
    let other = settled(&commands, &at, "other", b"o");

    let running = commands.mark_erased(PREFIX).expect("marked");
    assert_eq!(running, std::slice::from_ref(&kept));
    let late = BoxName::new(&format!("{PREFIX}c"), 1).expect("a name");
    assert!(matches!(commands.take(&late), Err(CommandError::Exists)));

    commands.erase(PREFIX).expect("erased");
    assert!(!commands.is_forgotten(forgotten.key()));
    for name in [&forgotten, &kept] {
        assert!(!at.outputs().join(name.output()).exists());
        assert!(!at.boxes().join(name.key()).exists());
    }
    assert_eq!(commands.all().expect("listed").0, [other]);
}

#[test]
fn a_file_that_a_crash_left_hides_no_box_and_goes() {
    let (_folder, at, commands) = body();
    let name = settled(&commands, &at, "one", b"");
    let left = at.boxes().join("new-0123456789abcdef0123456789abcdef");
    std::fs::write(&left, b"half").expect("a file");
    std::fs::write(at.boxes().join("odd"), b"").expect("a file");

    let (all, unread) = commands.all().expect("listed");
    assert_eq!(all, [name]);
    assert_eq!(unread.len(), 2);

    commands
        .drop_forgotten(SystemTime::now(), DAY)
        .expect("looked");
    assert!(!left.exists());
}

#[test]
fn only_the_beginning_of_a_conversation_s_keys_erases() {
    let (_folder, _at, commands) = body();
    for prefix in [
        "",
        "-",
        "abcdefghijkl",
        "abcd-fghijkl-",
        "abcdefghijk--",
        "0123456789abcdef0-",
    ] {
        assert!(commands.mark_erased(prefix).is_err(), "{prefix:?}");
    }
    // The 12 characters of a key of the plugin contract, and the number of a core in hexadecimal.
    for prefix in [PREFIX, "7-", "0123456789abcdef-"] {
        assert!(commands.mark_erased(prefix).is_ok(), "{prefix:?}");
        let late = BoxName::new(&format!("{prefix}1"), 1).expect("a name");
        assert!(matches!(commands.take(&late), Err(CommandError::Exists)));
    }
}
