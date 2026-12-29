//! The script of the stability tests: the inputs a run gives the body, and what each one asks for.

/// How many inputs the script holds.
pub const INPUTS: u32 = 50;

/// One command in this many outlasts the time `run` waits.
pub const LONG_EVERY: u32 = 10;

/// The file each command adds its line to, in the folder the commands run in.
pub const NUMBERS_FILE: &str = "numbers";

/// The file the edits change.
pub const EDITED_FILE: &str = "edited";

/// How long `run` is told to wait for a command.
pub const RUN_WAIT_SECONDS: u32 = 2;
/// How long `wait` is told to wait for it, which is longer than any command of a row goes on.
pub const WAIT_SECONDS: u32 = 300;
/// The tasks from this number on have a command that goes on far longer than anything a row times,
/// so that it ends by a signal and not by itself.
pub const HELD_FROM: u32 = 1_000_000;
/// How long such a command goes on by itself.
pub const HELD_SECONDS: u32 = 180;

/// What one input asks for: one command that adds one line, and one edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// The number of the input, from 1. It is the number the command writes.
    pub number: u32,
}

impl Task {
    /// The tasks of the whole script, in the order they are given.
    pub fn all() -> impl Iterator<Item = Task> {
        (1..=INPUTS).map(|number| Task { number })
    }

    /// Whether the command takes longer than `run` waits.
    pub fn outlasts_run(&self) -> bool {
        self.number.is_multiple_of(LONG_EVERY)
    }

    /// The file the command of this task holds a lock on for as long as it runs.
    pub fn lock_file(&self) -> String {
        format!("running-{}", self.number)
    }

    /// The command that adds the line of this task. The line is the number alone, so a command
    /// that ran twice shows as a number that is there twice.
    pub fn command(&self) -> String {
        let pause = if self.number >= HELD_FROM {
            format!("sleep {HELD_SECONDS}; ")
        } else if self.outlasts_run() {
            format!("sleep {}; ", 2 * RUN_WAIT_SECONDS)
        } else {
            String::new()
        };
        format!(
            "flock {} sh -c '{pause}echo {} >> {NUMBERS_FILE}'",
            self.lock_file(),
            self.number
        )
    }

    /// The command that says what became of the command of this task: `running` while its lock is
    /// held, and then `there` or `absent` for its line. The lock is read first, so a command that
    /// ends in between is not taken for one that never added its line.
    pub fn look(&self) -> String {
        format!(
            "if flock -w 1 {} true; then grep -qx {} {NUMBERS_FILE} && echo there || echo absent; \
             else echo running; fi",
            self.lock_file(),
            self.number
        )
    }

    /// The command that says what became of the edit of this task: `changed` or `open`.
    pub fn look_at_edit(&self) -> String {
        format!(
            "grep -qx '{}' {EDITED_FILE} && echo changed || echo open",
            self.edit().1.trim_end()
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

    /// The text the edit of this task looks for, and the text it puts in its place.
    pub fn edit(&self) -> (String, String) {
        (
            format!("line {:02}: open\n", self.number),
            format!("line {:02}: done\n", self.number),
        )
    }

    /// The edited file as it is before the script begins.
    pub fn edited_file_before() -> String {
        Task::all().map(|task| task.edit().0).collect()
    }

    /// The edited file as a run leaves it that did every edit once.
    pub fn edited_file_after() -> String {
        Task::all().map(|task| task.edit().1).collect()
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
        for number in [1, 7, 50, 110, HELD_FROM] {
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
    fn a_look_at_an_edit_tells_whether_it_is_there() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("adam-edit-{}", std::process::id()));
        fs::create_dir_all(&folder)?;
        let task = Task { number: 3 };

        fs::write(folder.join(EDITED_FILE), Task::edited_file_before())?;
        assert_eq!(output(&folder, &task.look_at_edit())?, "open");
        fs::write(folder.join(EDITED_FILE), Task::edited_file_after())?;
        assert_eq!(output(&folder, &task.look_at_edit())?, "changed");
        fs::remove_dir_all(&folder)
    }

    #[test]
    fn a_look_tells_a_command_that_runs_from_one_that_does_not() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("adam-look-{}", std::process::id()));
        fs::create_dir_all(&folder)?;
        let long = Task { number: LONG_EVERY };

        assert_eq!(output(&folder, &long.look())?, "absent");

        let mut running = shell(&folder, &long.command())?.spawn()?;
        thread::sleep(Duration::from_millis(500));
        assert_eq!(output(&folder, &long.look())?, "running");

        running.wait()?;
        assert_eq!(output(&folder, &long.look())?, "there");
        fs::remove_dir_all(&folder)
    }
}
