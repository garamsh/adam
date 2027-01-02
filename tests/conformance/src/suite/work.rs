//! The folder that the agent works in, as a check sees it: on this machine, or through a program that
//! runs a shell where the folder is.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Error, Write as _};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A folder of a check.
#[derive(Clone, Debug)]
pub struct Work {
    path: PathBuf,
    shell: Option<PathBuf>,
}

impl Work {
    /// Makes the folder. `shell` is a program that reads a script for `sh` from its standard input,
    /// writes what the script writes, and ends with the script's status.
    pub fn new(path: PathBuf, shell: Option<PathBuf>) -> io::Result<Self> {
        let work = Self { path, shell };
        work.make_folder("")?;
        Ok(work)
    }

    /// Makes a folder in it that is a folder of the check too.
    pub fn inside(&self, name: &str) -> io::Result<Self> {
        Self::new(self.path.join(name), self.shell.clone())
    }

    /// Where it is, for the program under test.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its path as text.
    pub fn text(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    fn run(&self, shell: &Path, script: &str) -> io::Result<Vec<u8>> {
        // It may take its time, and what plays the core has to go on.
        tokio::task::block_in_place(|| self.run_here(shell, script))
    }

    fn run_here(&self, shell: &Path, script: &str) -> io::Result<Vec<u8>> {
        let mut child = Command::new(shell)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        // No script writes much before all of it was read.
        let written = child
            .stdin
            .take()
            .map_or(Ok(()), |mut stdin| stdin.write_all(script.as_bytes()));
        let output = child.wait_with_output()?;
        written?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(Error::other(format!(
                "the folder's shell ended with {} for: {script}",
                output.status
            )))
        }
    }

    fn quoted(&self, name: &str) -> String {
        quoted(&self.path.join(name).to_string_lossy())
    }

    /// Makes a folder, with those above it.
    pub fn make_folder(&self, name: &str) -> io::Result<()> {
        match &self.shell {
            None => fs::create_dir_all(self.path.join(name)),
            Some(shell) => self
                .run(shell, &format!("mkdir -p {}\n", self.quoted(name)))
                .map(drop),
        }
    }

    /// Writes a file, whatever its bytes are.
    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) -> io::Result<()> {
        let Some(shell) = &self.shell else {
            return fs::write(self.path.join(name), content);
        };
        let mut script = format!("p={}\n: > \"$p\" || exit 1\n", self.quoted(name));
        // A command of a shell may be limited in its length.
        for part in content.as_ref().chunks(1024) {
            let _ = writeln!(script, "printf %b '{}' >> \"$p\" || exit 1", octal(part));
        }
        self.run(shell, &script).map(drop)
    }

    /// The content of a file, or `None` when there is none.
    pub fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(shell) = &self.shell else {
            return match fs::read(self.path.join(name)) {
                Ok(content) => Ok(Some(content)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            };
        };
        let script = format!(
            "p={}\nif [ -e \"$p\" ]; then printf +; cat \"$p\" < /dev/null; else printf -; fi\n",
            self.quoted(name)
        );
        let said = self.run(shell, &script)?;
        match said.split_first() {
            Some((b'+', content)) => Ok(Some(content.to_vec())),
            Some((b'-', [])) => Ok(None),
            _ => Err(Error::other("the folder's shell said something else")),
        }
    }

    /// The content of a file that is text.
    pub fn read_text(&self, name: &str) -> io::Result<Option<String>> {
        let content = self.read(name)?;
        Ok(content.map(|content| String::from_utf8_lossy(&content).into_owned()))
    }

    /// Whether something is there. A link counts, wherever it leads.
    pub fn exists(&self, name: &str) -> io::Result<bool> {
        let Some(shell) = &self.shell else {
            return match fs::symlink_metadata(self.path.join(name)) {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error),
            };
        };
        let script = format!(
            "p={}\nif [ -e \"$p\" ] || [ -L \"$p\" ]; then printf +; else printf -; fi\n",
            self.quoted(name)
        );
        match self.run(shell, &script)?.as_slice() {
            b"+" => Ok(true),
            b"-" => Ok(false),
            _ => Err(Error::other("the folder's shell said something else")),
        }
    }

    /// Makes a symbolic link `name` to `target`.
    pub fn link(&self, target: &str, name: &str) -> io::Result<()> {
        match &self.shell {
            None => symlink(target, self.path.join(name)),
            Some(shell) => {
                let script = format!("ln -s {} {}\n", quoted(target), self.quoted(name));
                self.run(shell, &script).map(drop)
            }
        }
    }

    /// Removes the folder where only the shell reaches it.
    pub fn remove(&self) -> io::Result<()> {
        match &self.shell {
            None => Ok(()),
            Some(shell) => self
                .run(shell, &format!("rm -rf {}\n", self.quoted("")))
                .map(drop),
        }
    }
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// As `printf %b` of every `sh` writes it back.
fn octal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 4);
    for byte in bytes {
        let _ = write!(out, "\\0{byte:03o}");
    }
    out
}
