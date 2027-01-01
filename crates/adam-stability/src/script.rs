//! The script of the stability tests: the inputs a run gives the body, and what each one asks for.

/// How many inputs the script holds.
pub const INPUTS: u32 = 50;

/// One command in this many outlasts the time `run` waits.
pub const LONG_EVERY: u32 = 10;

/// The file each command adds its line to, in the folder the commands run in.
pub const NUMBERS_FILE: &str = "numbers";

/// How the name of the file that the edit of a task changes begins. Each has its own, since an edit
/// sends the whole file, by which one could not tell whose edit it was.
pub const EDITED_FILE: &str = "edited-";

/// How the name of the file begins on which the command of a task holds a lock.
const LOCK_FILE: &str = "running-";

/// How long `run` is told to wait for a command.
pub const RUN_WAIT_SECONDS: u32 = 2;
/// How long `wait` is told to wait for it, which is longer than any command of a row goes on.
pub const WAIT_SECONDS: u32 = 300;
/// The tasks from this number on have a command that goes on far longer than anything a row times,
/// so that it ends by a signal and not by itself.
pub const HELD_FROM: u32 = 1_000_000;
/// How long such a command goes on by itself.
pub const HELD_SECONDS: u32 = 180;

/// The tasks above this number are one command each, which prints a line a second for as many seconds
/// as the number is above it, and no edit.
pub const LASTING_FROM: u32 = 2_000_000;

/// The task whose command is to run in a folder that is not there, so that it is refused.
pub const REFUSED: Task = Task { number: 900_000 };
/// The task whose command the model leaves running, so that its end comes when nothing waits for it.
pub const LEFT: Task = Task { number: 800_000 };
/// The folder that is not there.
pub const NO_FOLDER: &str = "/not-there";

/// What one input asks for: one command that adds one line and makes a file, and one edit of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// The number of the input, from 1. It is the number the command writes.
    pub number: u32,
}

impl Task {
    /// Whether one command is all it asks for, however that ends.
    pub fn is_one_command(&self) -> bool {
        self.number >= HELD_FROM || *self == REFUSED || *self == LEFT
    }

    /// The tasks of the whole script, in the order they are given.
    pub fn all() -> impl Iterator<Item = Task> {
        (1..=INPUTS).map(|number| Task { number })
    }

    /// Whether the command takes longer than `run` waits.
    pub fn outlasts_run(&self) -> bool {
        self.number.is_multiple_of(LONG_EVERY)
    }

    /// The task whose command goes on for this many seconds.
    pub fn lasting(seconds: u32) -> Task {
        Task {
            number: LASTING_FROM + seconds,
        }
    }

    /// For how many seconds the command goes on, if this is such a task.
    pub fn lasts(&self) -> Option<u32> {
        self.number.checked_sub(LASTING_FROM)
    }

    /// What the command of such a task prints.
    pub fn output(&self) -> String {
        let seconds = 1..=self.lasts().unwrap_or_default();
        seconds.map(|second| format!("second {second}\n")).collect()
    }

    /// The file the command of this task holds a lock on for as long as it runs.
    pub fn lock_file(&self) -> String {
        format!("{LOCK_FILE}{}", self.number)
    }

    /// The command that makes the file to edit and adds the line of this task. The line is the number
    /// alone, so a command that ran twice shows as a number that is there twice.
    pub fn command(&self) -> String {
        let pause = if let Some(seconds) = self.lasts() {
            format!(
                "i=0; while [ $i -lt {seconds} ]; do i=$((i + 1)); echo second $i; sleep 1; done; "
            )
        } else if self.number >= HELD_FROM {
            format!("sleep {HELD_SECONDS}; ")
        } else if self.outlasts_run() {
            format!("sleep {}; ", 2 * RUN_WAIT_SECONDS)
        } else {
            String::new()
        };
        let file = if self.is_one_command() {
            String::new()
        } else {
            format!(
                "echo {} > {}; ",
                self.edit().0.trim_end(),
                self.edited_file()
            )
        };
        format!(
            "flock {} sh -c '{pause}{file}echo {} >> {NUMBERS_FILE}'",
            self.lock_file(),
            self.number
        )
    }

    /// The arguments of the tool server's call that has the server run the command of this task.
    pub fn arguments(&self) -> String {
        format!("{{\"task\":{}}}", self.number)
    }

    /// The command that says what became of the command of this task: `running` while its lock is
    /// held, and then `there` or `absent` for its line. The lock is read first, so a command that
    /// ends in between is not taken for one that never added its line.
    pub fn look(&self) -> String {
        format!(
            "if flock -w 1 {} true; then grep -qsx {} {NUMBERS_FILE} && echo there || echo absent; \
             else echo running; fi",
            self.lock_file(),
            self.number
        )
    }

    /// The command that says what became of the edit of this task: `changed` or `open`.
    pub fn look_at_edit(&self) -> String {
        format!(
            "grep -qsx '{}' {} && echo changed || echo open",
            self.edit().1.trim_end(),
            self.edited_file()
        )
    }

    /// The task whose command, look or edit holds this text.
    pub fn of(text: &str) -> Option<Task> {
        let rest = ["running-", "line "]
            .iter()
            .find_map(|mark| text.split_once(mark))?
            .1;
        let end = rest
            .find(|one: char| !one.is_ascii_digit())
            .unwrap_or(rest.len());
        let number = rest[..end].parse().ok()?;
        Some(Task { number })
    }

    /// The tasks whose command or edit these bytes tell of. They are looked through once for all tasks,
    /// since a test that reads for long holds up every other body of its run.
    pub fn named_in(bytes: &[u8]) -> Vec<Task> {
        let mut named = Vec::new();
        for mark in [LOCK_FILE, EDITED_FILE] {
            let found = bytes.windows(mark.len()).enumerate();
            for (at, _) in found.filter(|(_, one)| *one == mark.as_bytes()) {
                let rest = &bytes[at + mark.len()..];
                let digits = rest.iter().take_while(|one| one.is_ascii_digit()).count();
                let number = std::str::from_utf8(&rest[..digits]).unwrap_or_default();
                named.extend(number.parse().map(|number| Task { number }));
            }
        }
        named
    }

    /// The text the edit of this task looks for, and the text it puts in its place.
    pub fn edit(&self) -> (String, String) {
        (
            format!("line {:02}: open\n", self.number),
            format!("line {:02}: done\n", self.number),
        )
    }

    /// The file the edit of this task changes.
    pub fn edited_file(&self) -> String {
        format!("{EDITED_FILE}{}", self.number)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::Path;
    use std::process::Command;
    use std::thread;
    use std::time::Duration;

    use super::*;

    fn shell(folder: &Path, command: &str) -> io::Result<Command> {
        let mut shell = Command::new("sh");
        shell.args(["-c", command]).current_dir(folder);
        Ok(shell)
    }

    fn output(folder: &Path, command: &str) -> io::Result<String> {
        let out = shell(folder, command)?.output()?.stdout;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    #[test]
    fn each_text_of_a_task_names_it() {
        for number in [1, 7, 50, 110, HELD_FROM, LASTING_FROM + 75] {
            let task = Task { number };
            for text in [
                task.command(),
                task.look(),
                task.look_at_edit(),
                task.edit().1,
            ] {
                assert_eq!(Task::of(&text), Some(task.clone()), "{text}");
            }
        }
    }

    #[test]
    fn the_tasks_that_bytes_tell_of_are_found() {
        let (one, other) = (Task { number: 1 }, Task { number: 12 });
        let mut bytes = vec![0xff, 0];
        bytes.extend(one.command().bytes());
        bytes.extend(b"\0edited-none running-\xff edited-");
        assert_eq!(Task::named_in(&bytes), [one.clone(), one]);

        let bytes = format!("a write to {}", other.edited_file());
        assert_eq!(Task::named_in(bytes.as_bytes()), [other]);
    }

    #[test]
    fn a_lasting_command_prints_a_line_a_second() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("adam-lasting-{}", std::process::id()));
        fs::create_dir_all(&folder)?;
        let task = Task::lasting(2);

        let printed = output(&folder, &task.command())?;

        assert_eq!(printed, task.output().trim());
        assert_eq!(fs::read_to_string(folder.join(NUMBERS_FILE))?, "2000002\n");
        fs::remove_dir_all(&folder)
    }

    #[test]
    fn a_command_makes_the_file_to_edit_and_a_look_tells_what_became_of_it() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("adam-edit-{}", std::process::id()));
        fs::create_dir_all(&folder)?;
        let task = Task { number: 3 };

        output(&folder, &task.command())?;
        let (old, new) = task.edit();
        let file = folder.join(task.edited_file());
        assert_eq!(fs::read_to_string(&file)?, old);
        assert_eq!(output(&folder, &task.look_at_edit())?, "open");
        fs::write(&file, new)?;
        assert_eq!(output(&folder, &task.look_at_edit())?, "changed");
        fs::remove_dir_all(&folder)
    }

    #[test]
    fn a_look_tells_a_command_that_runs_from_one_that_does_not() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("adam-look-{}", std::process::id()));
        fs::create_dir_all(&folder)?;
        let long = Task { number: LONG_EVERY };
        let look = shell(&folder, &long.look())?.output()?;

        // The brain shows the model both streams, so nothing but the answer may be there.
        assert_eq!((&*look.stdout, &*look.stderr), (&b"absent\n"[..], &b""[..]));

        let mut running = shell(&folder, &long.command())?.spawn()?;
        thread::sleep(Duration::from_millis(500));
        assert_eq!(output(&folder, &long.look())?, "running");

        running.wait()?;
        assert_eq!(output(&folder, &long.look())?, "there");
        fs::remove_dir_all(&folder)
    }
}
