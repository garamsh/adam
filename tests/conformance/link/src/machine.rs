//! Where the folder of a check is, and where its commands run: on this machine, or through a program that
//! runs a shell on another one.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Error, Write as _};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The machine of a check's folder.
#[derive(Clone, Debug, Default)]
pub struct Machine {
    /// A program that reads a script for `sh` from its standard input, writes what the script writes,
    /// and ends with the script's status. None: this machine.
    shell: Option<PathBuf>,
}

impl Machine {
    /// The one that `shell` reaches, or this one.
    pub fn new(shell: Option<PathBuf>) -> Self {
        Self { shell }
    }

    /// Whether it is reached through a shell.
    pub fn is_elsewhere(&self) -> bool {
        self.shell.is_some()
    }

    fn run(shell: &Path, script: &str) -> io::Result<Vec<u8>> {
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
                "the folder's shell ended with {}",
                output.status
            )))
        }
    }

    /// Makes a folder, with those above it.
    pub fn make_folder(&self, path: &Path) -> io::Result<()> {
        match &self.shell {
            None => fs::create_dir_all(path),
            Some(shell) => Self::run(shell, &format!("mkdir -p {}\n", quoted(path))).map(drop),
        }
    }

    /// Writes a file, whatever its bytes are.
    pub fn write(&self, path: &Path, content: impl AsRef<[u8]>) -> io::Result<()> {
        let Some(shell) = &self.shell else {
            return fs::write(path, content);
        };
        let path = quoted(path);
        Self::run(shell, &format!(": > {path}\n"))?;
        // A shell takes a script of a limited length, and a command in it too.
        for piece in content.as_ref().chunks(16 << 10) {
            let mut script = format!("p={path}\n");
            for part in piece.chunks(1 << 10) {
                let _ = writeln!(script, "printf %b '{}' >> \"$p\" || exit 1", octal(part));
            }
            Self::run(shell, &script)?;
        }
        Ok(())
    }

    /// The content of a file, or `None` when there is none.
    pub fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        let Some(shell) = &self.shell else {
            return match fs::read(path) {
                Ok(content) => Ok(Some(content)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            };
        };
        let script = format!(
            "p={}\nif [ -e \"$p\" ]; then printf +; cat \"$p\" < /dev/null; else printf -; fi\n",
            quoted(path)
        );
        match Self::run(shell, &script)?.split_first() {
            Some((b'+', content)) => Ok(Some(content.to_vec())),
            Some((b'-', [])) => Ok(None),
            _ => Err(Error::other("the folder's shell said something else")),
        }
    }

    /// Whether something is there. A link counts, wherever it leads.
    pub fn exists(&self, path: &Path) -> io::Result<bool> {
        let Some(shell) = &self.shell else {
            return match fs::symlink_metadata(path) {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error),
            };
        };
        let script = format!(
            "p={}\nif [ -e \"$p\" ] || [ -L \"$p\" ]; then printf +; else printf -; fi\n",
            quoted(path)
        );
        match Self::run(shell, &script)?.as_slice() {
            b"+" => Ok(true),
            b"-" => Ok(false),
            _ => Err(Error::other("the folder's shell said something else")),
        }
    }

    /// Makes a symbolic link `path` to `target`.
    pub fn link(&self, target: &str, path: &Path) -> io::Result<()> {
        match &self.shell {
            None => symlink(target, path),
            Some(shell) => {
                let target = quoted(Path::new(target));
                let script = format!("ln -s {target} {}\n", quoted(path));
                Self::run(shell, &script).map(drop)
            }
        }
    }

    /// Whether a process of this number runs and is not only waiting to be collected.
    pub fn alive(&self, process: &str) -> io::Result<bool> {
        let stat = Path::new("/proc").join(process).join("stat");
        let stat = match &self.shell {
            None => fs::read_to_string(stat).unwrap_or_default(),
            Some(shell) => {
                let script = format!("cat {} 2>/dev/null || :\n", quoted(&stat));
                String::from_utf8_lossy(&Self::run(shell, &script)?).into_owned()
            }
        };
        let state = stat
            .rsplit_once(") ")
            .and_then(|(_, after)| after.chars().next());
        Ok(state.is_some_and(|state| state != 'Z' && state != 'X'))
    }
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// As `printf %b` of every `sh` writes it back.
fn octal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 5);
    for byte in bytes {
        let _ = write!(out, "\\0{byte:03o}");
    }
    out
}
