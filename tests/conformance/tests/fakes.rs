//! Each fake passes its suite, and one that breaks a rule fails the check of that rule.

use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const PROGRAM: &str = env!("CARGO_BIN_EXE_adam-conformance");

struct Case {
    suite: &'static str,
    settings: &'static [&'static str],
    fake: &'static [&'static str],
}

const COMMAND: Case = Case {
    suite: "command",
    settings: &["--setting", "folder={folder}"],
    fake: &["plugin", "computer"],
};
const FILES: Case = Case {
    suite: "files",
    ..COMMAND
};
const TOOLS: Case = Case {
    suite: "tools",
    settings: &["--setting", "counter={folder}/counter"],
    fake: &["plugin", "tools"],
};
const BRAIN: Case = Case {
    suite: "brain",
    settings: &[],
    fake: &["plugin", "brain"],
};
const SPEAKER: Case = Case {
    suite: "speaker",
    settings: &["--setting", "heard={folder}/heard"],
    fake: &["plugin", "speaker"],
};
const MICROPHONE: Case = Case {
    suite: "microphone",
    settings: &["--setting", "sound={folder}/sound"],
    fake: &["plugin", "microphone"],
};
const MONITOR: Case = Case {
    suite: "monitor",
    settings: &[
        "--setting",
        "came={folder}/came",
        "--setting",
        "happens={folder}/happens",
    ],
    fake: &["plugin", "screen"],
};
const POINTER: Case = Case {
    suite: "pointer",
    ..MONITOR
};
const KEYBOARD: Case = Case {
    suite: "keyboard",
    ..MONITOR
};
const CORE: Case = Case {
    suite: "core",
    settings: &[],
    fake: &["core"],
};
const LAUNCHER: Case = Case {
    suite: "launcher",
    settings: &[],
    fake: &["launcher"],
};

impl Case {
    fn run(&self, more: &[&str], broken: Option<&str>) -> std::io::Result<Output> {
        let mut command = Command::new(PROGRAM);
        command.args(["suite", self.suite]);
        command.args(self.settings).args(more);
        command.args(["--", PROGRAM, "fake"]).args(self.fake);
        if let Some(fault) = broken {
            command.args(["--broken", fault]);
        }
        command.output()
    }

    fn passes(&self) {
        self.passes_with(&[]);
    }

    fn passes_with(&self, more: &[&str]) {
        match self.run(more, None) {
            Ok(output) => assert!(
                output.status.success(),
                "{}: {}",
                self.suite,
                String::from_utf8_lossy(&output.stdout)
            ),
            Err(error) => panic!("{error}"),
        }
    }

    /// Does what `notices` does for each pair, a few side by side: most of each run is waiting.
    fn notices_each(&self, faults: &[(&str, &str)]) {
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while let Some((fault, check)) =
                        faults.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        self.notices(fault, check);
                    }
                });
            }
        });
    }

    /// Runs the one check that has to notice the fault.
    fn notices(&self, fault: &str, check: &str) {
        match self.run(&["--only", check], Some(fault)) {
            Ok(output) => {
                let said = String::from_utf8_lossy(&output.stdout).into_owned();
                assert!(
                    said.contains(&format!("FAILED  {check}")),
                    "{} with `{fault}`: {said}{}",
                    self.suite,
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn the_fake_computer_passes_the_command_suite() {
    COMMAND.passes();
}

#[test]
fn the_command_suite_notices_a_broken_computer() {
    for (fault, check) in [
        (
            "takes-any-name",
            "a device's name with another number is refused",
        ),
        ("takes-any-run", "an action from another run is refused"),
        ("takes-late", "a late action is refused"),
        (
            "takes-unknown-fields",
            "an unknown field in an action is refused",
        ),
        ("takes-any-epoch", "an action from before a halt is refused"),
        ("ignores-halt", "a halt stops every command"),
        (
            "hides-what-runs",
            "a halt names a command that has not ended",
        ),
        (
            "ignores-cancel",
            "a cancel stops a command, and only that one",
        ),
        ("runs-twice", "the same sending twice starts one command"),
        (
            "erases-nothing",
            "what a forgotten conversation ran ends, and its outputs are gone",
        ),
        ("guesses-not-started", "a command outlives the connection"),
        (
            "guesses-not-started",
            "what was answered as not started never starts, however late it comes",
        ),
        (
            "ignores-cancel",
            "a halt during a long cut stops the command when it is found again",
        ),
    ] {
        COMMAND.notices(fault, check);
    }
}

#[test]
fn the_fake_computer_passes_the_files_suite() {
    FILES.passes();
}

/// A shell that is not where the suite runs would see its own folders. This one sees the same, and
/// notes each script.
#[test]
fn a_folder_is_reached_through_its_shell_alone() -> std::io::Result<()> {
    let folder = std::env::temp_dir().join(format!("adam-shell-{}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let (shell, notes) = (folder.join("shell"), folder.join("notes"));
    let text = format!(
        "#!/bin/sh\nscript=$(cat)\nprintf '%s\\n' \"$script\" >> {}\nexec sh -c \"$script\"\n",
        notes.display()
    );
    // `install` makes the program: a process that another test starts could hold a file that is written here
    // open, and Linux starts no program that is open for writing.
    let source = folder.join("shell.txt");
    std::fs::write(&source, text)?;
    let made = std::process::Command::new("install")
        .args(["-m", "755"])
        .args([&source, &shell])
        .status()?;
    assert!(made.success());
    let given = shell.to_string_lossy();
    for case in [COMMAND, FILES] {
        case.passes_with(&["--folder-shell", &given]);
    }
    let notes = std::fs::read_to_string(&notes)?;
    for part in ["mkdir -p", "printf %b", "cat ", "-L ", "ln -s", "rm -rf"] {
        assert!(notes.contains(part), "no script has `{part}`");
    }
    std::fs::remove_dir_all(&folder)?;

    // One that does nothing is noticed.
    let output = FILES.run(&["--folder-shell", "/bin/false"], None)?;
    assert!(!output.status.success());
    let output = TOOLS.run(&["--folder-shell", "/bin/sh"], None)?;
    assert_eq!(output.status.code(), Some(2));
    Ok(())
}

/// With a command box the fake launcher tells the computer its folders.
#[test]
fn the_fake_computer_passes_the_suites_as_a_unit() {
    for case in [COMMAND, FILES] {
        case.passes_with(&["--command-box", "yes"]);
    }
}

#[test]
fn the_files_suite_notices_a_broken_computer() {
    for (fault, check) in [
        (
            "takes-any-name",
            "a device's name with another number is refused",
        ),
        (
            "follows-links",
            "a path through a link is refused, with where it leads",
        ),
        (
            "ignores-digest",
            "a file changes only from the content that was seen",
        ),
    ] {
        FILES.notices(fault, check);
    }
}

#[test]
fn the_fake_tool_connection_passes_its_suite() {
    TOOLS.passes();
}

#[test]
fn the_tools_suite_notices_a_broken_connection() {
    for (fault, check) in [
        (
            "takes-unknown-fields",
            "an unknown field in an action is refused",
        ),
        ("ignores-halt", "a halt ends the calls"),
        ("ignores-cancel", "a cancelled call does not end done"),
        ("knows-every-tool", "a tool that is not there is a failure"),
    ] {
        TOOLS.notices(fault, check);
    }
}

/// The same server, of which the suite is told one call and not its counter.
const CALLED: Case = Case {
    settings: &["--call", r#"echo {"a": 1}"#],
    ..TOOLS
};

#[test]
fn a_server_with_tools_of_its_own_passes_the_tools_suite() -> std::io::Result<()> {
    CALLED.passes();
    let output = CALLED.run(&[], None)?;
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(said.contains("skipped a halt ends the calls"), "{said}");
    assert!(
        said.contains("ok      a call gives the answer of the tool"),
        "{said}"
    );
    Ok(())
}

#[test]
fn the_tools_suite_notices_a_broken_server_by_one_call() -> std::io::Result<()> {
    for (fault, check) in [
        (
            "takes-unknown-fields",
            "an unknown field in an action is refused",
        ),
        ("knows-every-tool", "a tool that is not there is a failure"),
    ] {
        CALLED.notices(fault, check);
    }
    for (call, check) in [
        ("roll {}", "it lists the tools of the server"),
        ("fail {}", "a call gives the answer of the tool"),
    ] {
        let output = TOOLS.run(&["--call", call, "--only", check], None)?;
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(said.contains(&format!("FAILED  {check}")), "{call}: {said}");
    }
    for call in ["echo", "echo [1]"] {
        assert_eq!(TOOLS.run(&["--call", call], None)?.status.code(), Some(2));
    }
    let output = COMMAND.run(&["--call", "echo {}"], None)?;
    assert_eq!(output.status.code(), Some(2));
    Ok(())
}

#[test]
fn the_fake_speaker_passes_its_suite() {
    SPEAKER.passes();
}

#[test]
fn the_speaker_suite_notices_a_broken_speaker() {
    for (fault, check) in [
        (
            "takes-unknown-fields",
            "an unknown field in an action is refused",
        ),
        ("ignores-halt", "a halt stops every play"),
        ("ignores-cancel", "a cancel stops the sound where it is"),
        (
            "ignores-cancel",
            "a cut stops the sound before the pieces that wait",
        ),
        (
            "forgets-an-early-cut",
            "a cut that comes before its play stops it",
        ),
        ("says-all-was-heard", "a cancel stops the sound where it is"),
        ("plays-all-at-once", "one play is heard after another"),
        (
            "outlives-its-brain",
            "a play whose brain is gone ends where it is",
        ),
        (
            "outlives-its-brain",
            "every play ends where it is when the speaker goes to another brain",
        ),
        (
            "takes-any-sound",
            "a piece with another number of samples ends the play",
        ),
        (
            "takes-any-format",
            "a format that it does not play is a failure",
        ),
    ] {
        SPEAKER.notices(fault, check);
    }
}

#[test]
fn the_fake_microphone_passes_its_suite() {
    MICROPHONE.passes();
}

#[test]
fn the_microphone_suite_notices_a_broken_microphone() {
    for (fault, check) in [
        (
            "counts-bytes",
            "a position says where in the sound a piece is",
        ),
        (
            "sends-long-pieces",
            "its pieces are of 10 ms to 100 ms, one after another",
        ),
        ("stops-at-a-halt", "a halt does not stop the sound"),
        (
            "tells-when-it-sends",
            "the time of a piece is that of its first sample",
        ),
    ] {
        MICROPHONE.notices(fault, check);
    }
}

#[test]
fn the_fake_screen_passes_the_suites_of_its_kinds() {
    for case in [MONITOR, POINTER, KEYBOARD] {
        case.passes();
    }
}

#[test]
fn the_suites_of_a_screen_notice_a_broken_one() {
    for (case, fault, check) in [
        (
            MONITOR,
            "draws-over-what-is-read",
            "a picture that is read is not drawn over",
        ),
        (
            MONITOR,
            "forgets-the-newest-picture",
            "while no slot is free it leaves pictures out, and then shows the newest",
        ),
        (
            MONITOR,
            "clicks-by-an-old-picture",
            "a new size comes with a new generation",
        ),
        (
            MONITOR,
            "ignores-a-person",
            "the generation goes up when a person comes and when the person goes",
        ),
        (
            MONITOR,
            "stops-pictures-at-a-halt",
            "a halt does not stop the pictures",
        ),
        (
            POINTER,
            "clicks-beyond-the-picture",
            "a position outside the picture is refused",
        ),
        (
            POINTER,
            "clicks-by-an-old-picture",
            "a click from before a new size is refused",
        ),
        (
            POINTER,
            "clicks-by-an-old-picture",
            "a click from before a person is refused",
        ),
        (
            POINTER,
            "ignores-what-changed",
            "a click on a part that has changed is refused",
        ),
        (
            POINTER,
            "takes-any-button",
            "a button that it does not have is refused",
        ),
        (
            POINTER,
            "ignores-a-person",
            "a person who comes has it alone",
        ),
        (POINTER, "holds-on-at-a-halt", "a halt lets every button go"),
        (
            POINTER,
            "holds-on-at-a-halt",
            "every button goes up when the core is gone",
        ),
        (
            KEYBOARD,
            "clicks-by-an-old-picture",
            "a text from before a new size is refused when it names its picture",
        ),
        (
            KEYBOARD,
            "takes-any-text",
            "a text that is too long is refused",
        ),
        (
            KEYBOARD,
            "types-on-after-a-cancel",
            "a cancel stops a text where it is",
        ),
        (
            KEYBOARD,
            "says-all-was-entered",
            "a halt stops a text where it is",
        ),
        (KEYBOARD, "holds-on-at-a-halt", "a halt lets every key go"),
    ] {
        case.notices(fault, check);
    }
}

#[test]
fn the_fake_brain_passes_its_suite() {
    BRAIN.passes();
}

/// The same fake brain, told to ask the model of the suite.
const ASKING: Case = Case {
    settings: &["--setting", "model_url={model}"],
    ..BRAIN
};

#[test]
fn the_fake_brain_that_asks_a_model_passes_its_suite() {
    ASKING.passes();
}

#[test]
fn the_brain_suite_notices_a_brain_that_asks_a_model_wrongly() {
    for (fault, check) in [
        (
            "goes-elsewhere",
            "it connects to no place but the one it was given",
        ),
        ("gives-up", "after a stream that breaks off it asks again"),
        ("gives-up", "after a 429 it asks again"),
        ("gives-up", "after a 5xx it asks again"),
        (
            "runs-cut-off-answers",
            "the calls of an answer that was too long are not run",
        ),
        (
            "hides-the-cause",
            "a text that the model's API refuses is reported with the cause",
        ),
    ] {
        ASKING.notices(fault, check);
    }
}

#[test]
fn the_brain_suite_notices_a_broken_brain() {
    for (fault, check) in [
        (
            "acts-first",
            "an input is on the disk before anything is done for it",
        ),
        (
            "new-keys",
            "after a loss it sends what was not started, under the same key",
        ),
        (
            "ignores-stop",
            "after a cancel it stops what runs and sends nothing more",
        ),
        (
            "ignores-stop",
            "a cancel before a restart gives up what was not started",
        ),
        (
            "ignores-stop",
            "what turns out to run after a stop is cancelled",
        ),
        (
            "prints-key",
            "the key of the model is in nothing it writes, says or prints",
        ),
        (
            "records-key",
            "the key of the model is in nothing it writes, says or prints",
        ),
    ] {
        BRAIN.notices(fault, check);
    }
}

#[test]
fn the_fake_core_passes_its_suite() {
    CORE.passes();
}

#[test]
fn the_core_suite_notices_a_broken_core() {
    CORE.notices_each(&[
        (
            "forgets-intents",
            "an intent outlives the core, and the connection is asked",
        ),
        (
            "takes-any-spec",
            "a spec with a field that the core does not know is refused",
        ),
        (
            "takes-later-parts",
            "a spec with a checker or an approval is refused by its name",
        ),
        (
            "takes-any-digest",
            "a kind with another digest than its package is refused",
        ),
        (
            "knows-no-brain-while-starting",
            "a say or a cancel before the first spec is sent again",
        ),
        (
            "takes-wrong-name",
            "action: a number and the name of another device -> REFUSAL_GONE",
        ),
        (
            "halts-only-open",
            "a halt stops what ended uncertain and still runs",
        ),
        (
            "forgets-unconfirmed",
            "an action not confirmed to have stopped is named until it ends",
        ),
        (
            "lists-only-the-named",
            "a halt names what nobody has said of whether it runs",
        ),
        (
            "takes-any-unconfirmed",
            "an answer to a halt that names no action of its own ends the plugin",
        ),
        (
            "keeps-not-started",
            "a key that was not started can be given up",
        ),
        (
            "sends-while-asking",
            "a unit gets no new action before it has answered for the open ones",
        ),
        (
            "believes-not-started",
            "`not started` reported of what was heard to run is uncertain",
        ),
        ("reuses-numbers", "a number is not given out twice"),
        (
            "waits-for-every-answer",
            "an action not answered for within 30 s ends uncertain",
        ),
        (
            "asks-without-mark",
            "a unit without a mark is asked for no old action",
        ),
        (
            "halts-for-anyone",
            "only a plugin that may halt halts the body",
        ),
        (
            "trusts-every-stream",
            "a stream is trusted only when the spec says so",
        ),
        (
            "trusts-every-text",
            "a text of the host is trusted only from a named source",
        ),
        (
            "takes-said-reach",
            "a unit reaches as far as the spec says, at least",
        ),
        (
            "needs-no-lock",
            "a unit outside a box is refused when the launcher gives no lock for it",
        ),
        (
            "drops-the-lock",
            "a unit outside a box has its lock for as long as it is registered",
        ),
        ("takes-any-holder", "a brain sends only to its own devices"),
        (
            "takes-any-report",
            "a connection reports only its own actions",
        ),
        (
            "takes-early-halt",
            "message: a halt is answered before the hello -> ends the plugin",
        ),
        (
            "ignores-reach",
            "a unit that is out of reach gets no action",
        ),
        (
            "takes-any-validity",
            "action: an action that is valid for no time -> REFUSAL_INVALID",
        ),
        (
            "expires-late",
            "an action goes to its device with its own bytes",
        ),
        (
            "takes-any-number-of-actions",
            "no more actions are open on a device than it allows",
        ),
        (
            "takes-any-ahead",
            "a piece too far ahead is refused, and none else",
        ),
        (
            "takes-any-bytes",
            "what a connection has to apply is bounded",
        ),
        (
            "tells-of-no-room",
            "what a connection has to apply is bounded",
        ),
        (
            "tells-of-room-first",
            "room for a refused piece is told after the refusal",
        ),
        (
            "keeps-what-never-started",
            "an output that never started takes no room of the next",
        ),
        (
            "takes-any-outcome",
            "an end whose outcome its reason does not have ends the plugin",
        ),
        ("takes-any-piece", "a piece out of its place is refused"),
        ("cuts-late", "a cut goes ahead of all else"),
        (
            "passes-after-a-cut",
            "a piece after the cut is not passed on",
        ),
        (
            "takes-any-position",
            "more is applied than was sent: ends the plugin",
        ),
        (
            "takes-any-position",
            "an end beyond what was sent ends the plugin",
        ),
        (
            "forgets-the-position",
            "an output that nobody can tell of ends where it was last told",
        ),
        (
            "takes-any-holder",
            "a brain sends pieces only of its own outputs",
        ),
        (
            "takes-any-limit",
            "a limit that does not fit the kind is refused",
        ),
        (
            "attaches-anything",
            "a host attaches only a connection of the spec",
        ),
        (
            "keeps-the-old-attachment",
            "a newer attachment takes the place of the older",
        ),
        (
            "keeps-old-kinds",
            "a change of the spec's kinds ends what a host attached",
        ),
        (
            "halts-for-anyone",
            "a host halts by its own call and not by a device",
        ),
        (
            "hands-over-without-a-release",
            "a seat goes to another brain, and what flowed from it is cut off",
        ),
        (
            "restarts-at-a-hand-over",
            "a seat goes to another brain, and what flowed from it is cut off",
        ),
        (
            "restarts-at-a-hand-over",
            "a seat takes a connection of the host with it, which stays attached",
        ),
        (
            "opens-before-the-release",
            "a brain gets a device only when the one before it was let go",
        ),
        (
            "opens-while-it-flows",
            "a device whose output was not stopped waits for its end",
        ),
        (
            "opens-while-it-flows",
            "a device that is registered again waits for the output that was not stopped",
        ),
        (
            "opens-while-it-flows",
            "a connection that comes back and says that an output runs keeps its device from another brain",
        ),
        (
            "hands-over-as-a-loss",
            "a sound that had come whole is cut off when its seat goes",
        ),
        ("drops-the-cause", "a text of the brain is an event, once"),
        (
            "drops-the-cause",
            "why a brain waits for its model is in an event and in the status",
        ),
        (
            "keeps-the-old-brain",
            "a brain whose conversation is forgotten starts anew and knows nothing",
        ),
        (
            "restarts-the-inputs",
            "a brain whose conversation is forgotten starts anew and knows nothing",
        ),
        (
            "takes-old-calls",
            "a brain whose conversation is forgotten starts anew and knows nothing",
        ),
        (
            "keeps-the-events",
            "nothing of a forgotten conversation is in the events or on the disk",
        ),
        (
            "forgets-in-silence",
            "a unit is told to erase until it has, and is named until then",
        ),
        (
            "waits-for-the-away",
            "a unit is told to erase until it has, and is named until then",
        ),
        (
            "hides-what-is-left",
            "a unit is told to erase until it has, and is named until then",
        ),
        (
            "forgets-again",
            "the same call to forget deletes nothing that came after",
        ),
        (
            "forgets-what-still-runs",
            "a command of a forgotten conversation is named by a halt until it is erased",
        ),
        (
            "tells-state-before-the-list",
            "a brain that gets a seat hears the state of its devices",
        ),
        (
            "forgets-state-at-a-hand-over",
            "a brain that gets a seat hears the state of its devices",
        ),
        (
            "lends-every-picture",
            "a brain has one picture at a time, and then the newest",
        ),
        (
            "loses-what-a-dead-brain-held",
            "a brain that is ended gives its picture back",
        ),
        (
            "hides-the-end-of-a-pool",
            "a newer pool takes the place of the older, which is read to the end",
        ),
        (
            "takes-any-memory",
            "pools: a pool whose memory can change its size -> ends the plugin",
        ),
        (
            "takes-what-is-not-free",
            "pools: an event in a slot that is not free -> ends the plugin",
        ),
        (
            "takes-any-return",
            "pools: a slot given back that the brain does not hold -> ends the plugin",
        ),
    ]);
}

#[test]
fn the_fake_launcher_passes_its_suite() {
    LAUNCHER.passes();
}

#[test]
fn the_launcher_suite_notices_a_broken_launcher() {
    for (fault, check) in [
        (
            "allows-every-unit",
            "a key and a unit outside a box are kept apart",
        ),
        (
            "leaks-descriptors",
            "a plugin inherits its descriptors and nothing else",
        ),
        ("leaves-children", "a plugin is ended with all it started"),
        (
            "lends-no-lock",
            "a unit outside a box keeps a key out also when its launcher was killed",
        ),
        ("opens-body", "no box holds the body's folder"),
        ("starts-any", "a program with another digest is not started"),
        (
            "passes-environment",
            "a plugin's environment is what is written down",
        ),
        ("only-looks", "a name that was asked about never starts"),
        ("opens-twice", "a name is opened once"),
        (
            "erases-nothing",
            "the commands of a forgotten conversation end, and their outputs are gone",
        ),
        (
            "opens-what-was-erased",
            "no command of a forgotten conversation is opened",
        ),
    ] {
        LAUNCHER.notices(fault, check);
    }
    // Where no process may dump a core at all, the broken launcher keeps the rule by chance.
    let most = rustix::process::getrlimit(rustix::process::Resource::Core).maximum;
    if most != Some(0) {
        LAUNCHER.notices("lets-cores-dump", "nothing dumps a core");
    }
}
