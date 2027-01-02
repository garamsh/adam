//! No box may say what another one gets.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_box::Program;
use adam_launcher::{BodyPrograms, Given, GivenError, Machine, Source};

struct Home {
    _folder: tempfile::TempDir,
    root: PathBuf,
    machine: Machine,
}

fn home() -> Home {
    let folder = tempfile::tempdir().expect("a folder");
    let root = folder.path().canonicalize().expect("its real path");
    for body in ["bodies/one", "bodies/two", "work/inner", "other"] {
        std::fs::create_dir_all(root.join(body)).expect("folders");
    }
    let machine = Machine::at(root.join("bodies/machine"));
    Home {
        _folder: folder,
        root,
        machine,
    }
}

impl Home {
    fn give(&self, body: &str, sources: &[(&str, bool)]) -> Result<Given, GivenError> {
        let sources = sources
            .iter()
            .map(|(path, writable)| Source::now(self.root.join(path), *writable))
            .collect();
        self.machine.give(&self.body(body), "plugin", "1", sources)
    }

    fn body(&self, name: &str) -> PathBuf {
        self.root.join("bodies").join(name)
    }

    fn release(&self, body: &str) -> bool {
        self.machine
            .release(&self.body(body), "plugin", "1", Duration::ZERO)
            .expect("looked")
    }
}

#[test]
fn a_box_does_not_get_what_is_reached_through_a_folder_that_another_writes_in() {
    let home = home();
    let writer = home.give("one", &[("work", true)]).expect("given");
    assert!(matches!(
        home.give("two", &[("work/inner", false)]),
        Err(GivenError::Conflict { .. })
    ));
    // The other way round too: who would write over what another was given.
    drop(writer);
    let reader = home.give("two", &[("work/inner", false)]).expect("given");
    assert!(matches!(
        home.give("one", &[("work", true)]),
        Err(GivenError::Conflict { .. })
    ));
    drop(reader);
}

#[test]
fn a_start_counts_for_as_long_as_a_box_holds_its_lock() {
    let home = home();
    let given = home.give("one", &[("work", true)]).expect("given");
    let of_a_box = given.share().expect("shared");
    drop(given);
    assert!(!home.release("one"));
    assert!(home.give("two", &[("work/inner", false)]).is_err());
    drop(of_a_box);
    home.give("two", &[("work/inner", false)])
        .expect("nobody writes any more");
    assert!(home.release("one"));
}

#[test]
fn a_link_that_a_box_could_have_put_there_is_refused_after_it_ended() {
    let home = home();
    drop(home.give("one", &[("work", true)]).expect("given"));
    symlink(home.root.join("other"), home.root.join("work/turned")).expect("a link");
    assert!(matches!(
        home.give("two", &[("work/turned", false)]),
        Err(GivenError::Link { .. })
    ));
}

#[test]
fn what_leads_elsewhere_than_at_the_start_is_refused() {
    let home = home();
    symlink(home.root.join("work"), home.root.join("named")).expect("a link");
    let given = home.give("one", &[("named", false)]).expect("given");
    std::fs::remove_file(home.root.join("named")).expect("removed");
    symlink(home.root.join("other"), home.root.join("named")).expect("a link");
    let now = [Source::now(home.root.join("named"), false)];
    assert!(matches!(given.check(&now), Err(GivenError::Moved { .. })));

    // The one who takes up a start keeps to what it was started with.
    let again = home
        .machine
        .take_up(&home.body("one"), "plugin", "1", now.to_vec())
        .expect("taken up");
    assert!(again.check(&now).is_err());
}

#[test]
fn no_box_writes_where_a_program_outside_every_box_is() {
    let home = home();
    let programs = |path: &Path| {
        let program = Program {
            of: "the core".to_owned(),
            names: vec![path.to_owned()],
        };
        move |held: &mut BodyPrograms| held.core = Some(program)
    };
    std::fs::write(home.root.join("work/core"), b"").expect("a program");
    home.machine
        .note_programs(&home.body("one"), programs(&home.root.join("work/core")))
        .expect("nothing runs");
    assert!(matches!(
        home.give("two", &[("work", true)]),
        Err(GivenError::HoldsProgram { .. })
    ));
    home.give("two", &[("work", false)]).expect("only read");
    assert!(home.release("two"));

    let writer = home.give("two", &[("other", true)]).expect("given");
    std::fs::write(home.root.join("other/core"), b"").expect("a program");
    assert!(matches!(
        home.machine
            .note_programs(&home.body("one"), programs(&home.root.join("other/core"))),
        Err(GivenError::HoldsProgram { .. })
    ));
    drop(writer);

    // The programs of a body that was deleted count no more.
    std::fs::remove_dir_all(home.body("one")).expect("deleted");
    home.give("two", &[("work", true)]).expect("given");
}

#[test]
fn a_body_whose_name_is_not_text_is_given_nothing_and_notes_nothing() {
    use std::os::unix::ffi::OsStrExt as _;
    let home = home();
    let body = home
        .body("one")
        .with_file_name(std::ffi::OsStr::from_bytes(b"b\xff"));
    std::fs::create_dir_all(&body).expect("made");
    assert!(matches!(
        home.machine.give(&body, "plugin", "1", Vec::new()),
        Err(GivenError::Unnamed(_))
    ));
    assert!(matches!(
        home.machine.note_programs(&body, |_| {}),
        Err(GivenError::Unnamed(_))
    ));
}

#[test]
fn what_another_launcher_noted_counts_also_under_a_name_that_is_not_text() {
    use std::os::unix::ffi::OsStrExt as _;
    let home = home();
    let name = std::ffi::OsStr::from_bytes(b"b\xff");
    std::fs::create_dir_all(home.root.join("bodies").join(name)).expect("made");
    // As the launcher in Go writes it.
    let noted = home.root.join("bodies/machine/programs");
    std::fs::create_dir_all(&noted).expect("made");
    let programs = BodyPrograms {
        core: Some(Program {
            of: "the core".to_owned(),
            names: vec![home.root.join("work/core")],
        }),
        others: Vec::new(),
    };
    let content = serde_json::to_vec(&programs).expect("written out");
    std::fs::write(noted.join(name), content).expect("written");
    assert!(matches!(
        home.give("two", &[("work", true)]),
        Err(GivenError::HoldsProgram { .. })
    ));
}

#[test]
fn the_wait_for_another_launcher_ends() {
    let home = home();
    drop(home.give("one", &[]).expect("given"));
    let guard = std::fs::File::open(home.root.join("bodies/machine/guard")).expect("the guard");
    guard.lock().expect("held as another launcher holds it");
    let refused = home.give("two", &[]).map(drop).expect_err("refused");
    assert!(refused.to_string().contains("guard"), "{refused}");
}
