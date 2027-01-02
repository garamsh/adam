//! What the computer says is read here, and nowhere else: how much of it is taken, and what shape it
//! has to have. A command on the computer can change every file the connection reads there, so none
//! of it is taken for granted.

use std::collections::VecDeque;

use adam_sdk::kinds::messages::command as kind;
use bytes::Bytes;

use crate::api::ApiError;
use crate::command::{Error, Event, MAX_OUTPUT_BYTES, Stop};

/// Most of one line of an `exec`'s answer. MICA carries output in pieces of 64 KiB.
pub(crate) const MAX_LINE_BYTES: usize = 256 * 1024;
/// Most that a short script prints, standard output and standard error together. The longest right
/// answer is the head and the tail of an output, 40 KiB.
pub(crate) const MAX_ANSWER_BYTES: usize = 64 * 1024;
/// Most read of the body of a refusal.
pub(crate) const MAX_REFUSAL_BYTES: usize = 64 * 1024;
/// Most of a listing or of what a search found, as the node API sends it.
pub(crate) const MAX_LISTING_BYTES: usize = 32 * 1024 * 1024;
/// Most characters of the computer's words that go into an error or an end.
pub(crate) const MAX_SAID_CHARS: usize = 200;
/// Most bytes of a path.
pub(crate) const MAX_PATH_BYTES: usize = 4096;
/// Most bytes of one piece of output.
pub(crate) const MAX_PIECE_BYTES: usize = 64 * 1024;
/// Most of one line of a follow: a word, a name and a status.
const MAX_FOLLOW_LINE_BYTES: usize = 4096;
/// A mark is this many hex digits.
const MARK_DIGITS: usize = 32;

/// The start of a text, short enough for an error.
pub(crate) fn clip(text: &str) -> String {
    text.chars().take(MAX_SAID_CHARS).collect()
}

fn broken(what: &str, said: &str) -> ApiError {
    ApiError::Broken(format!("{what} said {:?}", clip(said)))
}

/// What `check.sh` found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Check {
    pub(crate) owner: String,
    pub(crate) user: String,
    pub(crate) folder: String,
    pub(crate) shell: String,
    pub(crate) mark: String,
    pub(crate) state: String,
}

pub(crate) fn check(said: &str) -> Result<Check, ApiError> {
    let wrong = || broken("the check", said);
    let [uid, gid, user, folder, shell, mark, state] = said.lines().collect::<Vec<_>>()[..] else {
        return Err(wrong());
    };
    let number = |text: &str| text.parse::<u32>().map_err(|_| wrong());
    // The state folder may be `.adam` below the longest folder.
    let path = |text: &str| text.starts_with('/') && text.len() <= 2 * MAX_PATH_BYTES;
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if user.is_empty()
        || user.len() > MAX_SAID_CHARS
        || ![folder, shell, state].into_iter().all(path)
        || mark.len() != MARK_DIGITS
        || !mark.bytes().all(hex)
    {
        return Err(wrong());
    }
    Ok(Check {
        owner: format!("{}:{}", number(uid)?, number(gid)?),
        user: user.to_owned(),
        folder: folder.to_owned(),
        shell: shell.to_owned(),
        mark: mark.to_owned(),
        state: state.to_owned(),
    })
}

/// A command's status line.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// The folder to run in could not be entered.
    Folder,
    /// There was no room.
    NoRoom,
    /// The command ran.
    Ran {
        how: kind::start_end::How,
        /// Never more than [`MAX_OUTPUT_BYTES`], also where the file was made longer.
        bytes: u64,
        dropped: u64,
        stopped: Option<Stop>,
    },
}

pub(crate) fn status(line: &str) -> Result<Status, ApiError> {
    use kind::start_end::How;
    let wrong = || broken("a status", line);
    let words: Vec<&str> = line.split(' ').collect();
    let (how, code, bytes, dropped, stop) = match words[..] {
        ["folder"] => return Ok(Status::Folder),
        ["noroom"] => return Ok(Status::NoRoom),
        [how, code, bytes, dropped, stop] => (how, code, bytes, dropped, stop),
        _ => return Err(wrong()),
    };
    let code: u8 = code.parse().map_err(|_| wrong())?;
    let how = match how {
        "exit" => How::ExitStatus(code.into()),
        "signal" => How::Signal(code.into()),
        _ => return Err(wrong()),
    };
    let bytes: u64 = bytes.parse().map_err(|_| wrong())?;
    Ok(Status::Ran {
        how,
        bytes: bytes.min(MAX_OUTPUT_BYTES),
        dropped: dropped.parse().map_err(|_| wrong())?,
        stopped: match stop {
            "cancel" => Some(Stop::Cancel),
            "halt" => Some(Stop::Halt),
            _ => None,
        },
    })
}

/// A SHA-256 digest in hex, as `sha256sum` prints it.
pub(crate) fn digest(text: &str) -> Result<Vec<u8>, ApiError> {
    let wrong = || broken("a digest", text);
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(wrong());
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).map_err(|_| wrong()))
        .collect()
}

/// An event of a follow, or an end whose status is still to be read.
#[derive(Debug)]
pub(crate) enum Said {
    Event(Event),
    Status(String),
}

struct Command {
    name: String,
    folder: String,
    offset: u64,
    running: bool,
    over: bool,
}

/// What `follow.sh` says, read as it comes.
pub(crate) struct Words {
    commands: Vec<Command>,
    buffer: Vec<u8>,
    /// Up to here the buffer holds no end of a line.
    scanned: usize,
    /// The piece of output being read: which command's, and how many bytes are still to come.
    piece: Option<(usize, usize)>,
    /// What was read and not yet taken.
    pub(crate) ready: VecDeque<(usize, Said)>,
}

impl Words {
    /// Of the commands `followed`: each its name, its folder and the offset of its output.
    pub(crate) fn new(followed: impl IntoIterator<Item = (String, String, u64)>) -> Self {
        let commands = followed.into_iter().map(|(name, folder, offset)| Command {
            name,
            folder,
            offset,
            running: false,
            over: false,
        });
        Self {
            commands: commands.collect(),
            buffer: Vec::new(),
            scanned: 0,
            piece: None,
            ready: VecDeque::new(),
        }
    }

    pub(crate) fn folder(&self, which: usize) -> &str {
        &self.commands[which].folder
    }

    /// Whether every command has come to its last word.
    pub(crate) fn all_over(&self) -> bool {
        self.commands.iter().all(|command| command.over)
    }

    pub(crate) fn read(&mut self, data: &[u8]) -> Result<(), Error> {
        self.buffer.extend_from_slice(data);
        let mut at = 0;
        let read = self.take(&mut at);
        self.buffer.drain(..at);
        read
    }

    /// Takes what is whole in the buffer from `at` on, and moves `at` behind it.
    fn take(&mut self, at: &mut usize) -> Result<(), Error> {
        loop {
            let rest = &self.buffer[*at..];
            if let Some((which, left)) = self.piece {
                let length = left.min(rest.len()).min(MAX_PIECE_BYTES);
                if length == 0 {
                    return Ok(());
                }
                let data = Bytes::copy_from_slice(&rest[..length]);
                *at += length;
                let offset = self.commands[which].offset;
                self.commands[which].offset += length as u64;
                self.piece = (left > length).then_some((which, left - length));
                let output = Event::Output { offset, data };
                self.ready.push_back((which, Said::Event(output)));
                continue;
            }
            let end = rest.iter().skip(self.scanned).position(|b| *b == b'\n');
            let length = end.map_or(rest.len(), |end| self.scanned + end);
            if length > MAX_FOLLOW_LINE_BYTES {
                return Err(ApiError::Broken("a follow said a line without end".into()).into());
            }
            if end.is_none() {
                self.scanned = length;
                return Ok(());
            }
            let line = String::from_utf8_lossy(&rest[..length]).into_owned();
            *at += length + 1;
            self.scanned = 0;
            self.line(&line)?;
        }
    }

    fn line(&mut self, line: &str) -> Result<(), Error> {
        let wrong = || Error::from(broken("a follow", line));
        match line {
            "." => return Ok(()),
            "changed" => return Err(Error::Changed),
            _ => {}
        }
        let (word, rest) = line.split_once(' ').ok_or_else(wrong)?;
        let (name, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let which = self.commands.iter().position(|c| c.name == name);
        let which = which.ok_or_else(wrong)?;
        // Nothing follows a command's last word.
        if self.commands[which].over {
            return Err(wrong());
        }
        match word {
            "running" => self.started(which),
            "out" => {
                let (offset, length) = rest.split_once(' ').ok_or_else(wrong)?;
                let length: usize = length.parse().map_err(|_| wrong())?;
                let expected = self.commands[which].offset;
                let past = expected.saturating_add(length as u64) > MAX_OUTPUT_BYTES;
                if offset.parse() != Ok(expected) || length > MAX_PIECE_BYTES || past {
                    return Err(wrong());
                }
                self.started(which);
                self.piece = Some((which, length));
            }
            "end" => self.last(which, Said::Status(rest.to_owned())),
            "never" => self.last(which, Said::Event(Event::Never)),
            "gone" => self.last(which, Said::Event(Event::Lost)),
            "bad" => {
                let why = "its output or its status is no file that can be read";
                self.last(which, Said::Event(Event::Unreadable(why.into())));
            }
            _ => return Err(wrong()),
        }
        Ok(())
    }

    fn started(&mut self, which: usize) {
        let command = &mut self.commands[which];
        if !command.running {
            command.running = true;
            let output_path = format!("{}/out", command.folder);
            let running = Event::Running(kind::StartRunning { output_path });
            self.ready.push_back((which, Said::Event(running)));
        }
    }

    fn last(&mut self, which: usize, said: Said) {
        self.commands[which].over = true;
        self.ready.push_back((which, said));
    }
}

/// The words that name a command's group: its number, when its first process began, and the boot
/// id. `None` for anything else, since the group is signalled.
pub(crate) fn group(said: &str) -> Option<String> {
    let mut words = said.split_whitespace();
    let (number, began, boot) = (words.next()?, words.next()?, words.next()?);
    let digits = |word: &str| word.len() <= 20 && word.bytes().all(|b| b.is_ascii_digit());
    let boot_id = boot.len() == 36 && boot.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    let group = !number.starts_with('0') && number != "1" && digits(number) && digits(began);
    (words.next().is_none() && group && boot_id).then(|| format!("{number} {began} {boot}"))
}

#[cfg(test)]
mod tests {
    use adam_sdk::kinds::messages::command::start_end::How;

    use super::*;

    fn words() -> Words {
        Words::new([("k.1".to_owned(), "/s/k.1".to_owned(), 0)])
    }

    #[test]
    fn a_follow_takes_no_more_than_it_may() {
        let too_long = "a".repeat(MAX_FOLLOW_LINE_BYTES + 1);
        let too_much = format!("out k.1 0 {}\n", MAX_PIECE_BYTES + 1);
        for said in [
            too_long.as_str(),
            &too_much,
            "out k.1 1 1\n",
            "out k.1 0 -1\n",
            "out other.1 0 1\nx",
            "end k.1 folder\nrunning k.1\n",
            "unheard k.1\n",
        ] {
            assert!(words().read(said.as_bytes()).is_err(), "{said:.40?}");
        }
    }

    #[test]
    fn a_follow_stops_at_the_most_output_of_a_command() {
        let at = MAX_OUTPUT_BYTES - 1;
        let mut words = Words::new([("k.1".to_owned(), String::new(), at)]);

        let past = words.read(format!("out k.1 {at} 2\nab").as_bytes());

        assert!(past.is_err());
    }

    #[test]
    fn a_line_that_comes_in_pieces_is_one_line() {
        let mut words = words();
        for piece in ["ru", "nning k", ".1\nout k.1 0 3\na", "bc", ".\n"] {
            words.read(piece.as_bytes()).expect("it reads");
        }

        assert_eq!(words.ready.len(), 3);
        assert!(!words.all_over());
    }

    #[test]
    fn a_status_is_five_words_of_the_right_shape_or_one() {
        for wrong in [
            "",
            "exit",
            "exit x 0 0 -",
            "exit 256 0 0 -",
            "exit -1 0 0 -",
            "ran 0 0 0 -",
            "exit 0 -1 0 -",
            "exit 0 0 x -",
            "exit 0 0 0 - more",
        ] {
            assert!(status(wrong).is_err(), "{wrong:?}");
        }
        let long = status("signal 9 999999999999 5 halt").expect("a status");
        let how = How::Signal(9);
        let stopped = Some(Stop::Halt);
        let ran = Status::Ran {
            how,
            bytes: MAX_OUTPUT_BYTES,
            dropped: 5,
            stopped,
        };
        assert_eq!(long, ran);
    }

    #[test]
    fn a_digest_is_64_hex_digits() {
        assert_eq!(digest(&"0f".repeat(32)).expect("a digest"), [15; 32]);
        for wrong in [
            "",
            "0f",
            &"0g".repeat(32),
            &"0f".repeat(33),
            &"é".repeat(32),
        ] {
            assert!(digest(wrong).is_err(), "{wrong:.20?}");
        }
    }

    #[test]
    fn a_check_has_seven_lines_of_the_right_shape() {
        let mark = "0a".repeat(16);
        let right = ["1", "2", "me", "/f", "/bin/sh", mark.as_str(), "/f/.adam"];
        let said = |lines: &[&str]| check(&lines.join("\n"));
        assert_eq!(said(&right).expect("a check").owner, "1:2");

        let user = "u".repeat(MAX_SAID_CHARS + 1);
        let path = format!("/{}", "p".repeat(2 * MAX_PATH_BYTES));
        let wrong = [
            (0, "-1"),
            (1, "x"),
            (2, ""),
            (2, user.as_str()),
            (3, "f"),
            (3, path.as_str()),
            (4, "sh"),
            (5, "short"),
            (5, &"0A".repeat(16)),
            (6, "s"),
        ];
        for (line, value) in wrong {
            let mut lines = right;
            lines[line] = value;
            assert!(said(&lines).is_err(), "{line} {value:.20?}");
        }
        assert!(said(&right[..6]).is_err());
    }
}
