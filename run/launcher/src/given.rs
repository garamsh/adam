//! What one start of a plugin gets of the machine, in its box and in those of its commands. It is a
//! file that all bodies on the machine see. The launcher, the plugin's box and the box of each
//! command hold a lock on it, so it counts until the last of them has ended, whatever the plugin was
//! started with since and whether a launcher runs.
//!
//! No box may be able to say what another one gets: by a link that it puts at the place of a folder
//! or a socket, or of a program that runs outside every box.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use adam_box::{Program, leads, link_in, open_behind_no_link};
use rustix::fs::FlockOperation;
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::Machine;
use crate::disk::{DiskError, failed, hex, write_whole};
use crate::machine::lock;

/// How long after the end of a box a lock of it may still seem held.
const LATE_RELEASE: Duration = Duration::from_millis(500);

/// Why a box does not get what it names.
#[derive(Debug, thiserror::Error)]
pub enum GivenError {
    /// A name leads elsewhere than when the plugin was started.
    #[error("{} leads to {} now, and not to what it did when {plugin} was started: start that again", path.display(), real.display())]
    Moved {
        /// The name in the spec.
        path: PathBuf,
        /// Where it leads.
        real: PathBuf,
        /// Whose start it was.
        plugin: String,
    },
    /// A name changed while it was looked at.
    #[error("{} led to {} a moment ago, and leads to {} now", path.display(), was.display(), is.display())]
    Changed {
        /// The name in the spec.
        path: PathBuf,
        /// Where it led.
        was: PathBuf,
        /// Where it leads.
        is: PathBuf,
    },
    /// A box could put another folder at the place of one that another box gets.
    #[error("{}, for {reader}, leads through {}, where a box of {writer} may write and so could put another folder at its place", path.display(), through.display())]
    Conflict {
        /// The name that a box could turn elsewhere.
        path: PathBuf,
        /// Who gets it.
        reader: String,
        /// The folder that is written in.
        through: PathBuf,
        /// Who writes.
        writer: String,
    },
    /// The body's folder has a name that is not text.
    #[error("the name of the folder {} is not text", .0.display())]
    Unnamed(PathBuf),
    /// A box could change a program that runs in no box.
    #[error("{}, where a box of {writer} may write, holds the program of {of} of the body {body}, or a link to it, and that runs in no box", through.display())]
    HoldsProgram {
        /// The folder that is written in.
        through: PathBuf,
        /// Who writes.
        writer: String,
        /// Whose program.
        of: String,
        /// Of which body.
        body: String,
    },
    /// A link that a box could have put there.
    #[error("{} passes the link {}, which a box could have put there: name the place itself that is meant", path.display(), link.display())]
    Link {
        /// The name in the spec.
        path: PathBuf,
        /// The link.
        link: PathBuf,
    },
    /// A file that is shared does not hold what it should.
    #[error("{}: {source}", path.display())]
    Unread {
        /// The file.
        path: PathBuf,
        /// Why.
        source: serde_json::Error,
    },
    /// The disk or the kernel refused.
    #[error(transparent)]
    Disk(#[from] DiskError),
}

/// Something of the machine that a box gets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// Its name in the spec.
    pub path: PathBuf,
    /// The place that this led to when the plugin was started.
    pub real: PathBuf,
    /// Whether the box may change it.
    pub writable: bool,
}

impl Source {
    /// What a name leads to now.
    #[must_use]
    pub fn now(path: impl Into<PathBuf>, writable: bool) -> Self {
        let path = path.into();
        let real = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        Self {
            path,
            real,
            writable,
        }
    }
}

/// The programs that a body runs outside every box. All bodies see them, for as long as the folder
/// of the body is there: one that does not run now runs them at its next start.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BodyPrograms {
    /// Stays that of the last core until the next one connects.
    pub core: Option<Program>,
    /// The others.
    pub others: Vec<Program>,
}

impl BodyPrograms {
    fn all(&self) -> impl Iterator<Item = &Program> {
        self.core.iter().chain(&self.others)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Noted {
    body: String,
    plugin: String,
    sources: Vec<Source>,
}

impl Noted {
    fn whose(&self) -> String {
        format!("{} of {}", self.plugin, self.body)
    }
}

/// What a plugin was given, held for as long as this or a [`Given::share`] of it is open.
#[derive(Debug)]
pub struct Given {
    plugin: String,
    sources: Vec<Source>,
    file: File,
}

impl Given {
    /// The lock for one more box.
    pub fn share(&self) -> io::Result<OwnedFd> {
        self.file.as_fd().try_clone_to_owned()
    }

    /// Refuses what is not what the plugin was started with. `sources` are of files that are open,
    /// and these are what is mounted, so nothing can change between this look and the mount.
    pub fn check(&self, sources: &[Source]) -> Result<(), GivenError> {
        match sources.iter().find(|s| !self.sources.contains(s)) {
            None => Ok(()),
            Some(s) => Err(GivenError::Moved {
                path: s.path.clone(),
                real: s.real.clone(),
                plugin: self.plugin.clone(),
            }),
        }
    }
}

impl AsFd for Given {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

/// Names the file of one start of a plugin among those of all bodies. `body` is its folder.
fn name_of(body: &Path, plugin: &str, instance: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(body.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(plugin);
    hash.update([0]);
    hash.update(instance);
    hex(&hash.finalize())
}

/// The name by which the bodies of a machine know one of them. One that cannot be written down as
/// it is would be taken for another, or for one that was deleted.
fn body_name(body: &Path) -> Result<String, GivenError> {
    body.file_name()
        .and_then(OsStr::to_str)
        .map(str::to_owned)
        .ok_or_else(|| GivenError::Unnamed(body.to_owned()))
}

/// Opens a folder that a box could write in, also when a person moved it and left a link.
fn open_written(path: &Path) -> io::Result<OwnedFd> {
    open_behind_no_link(&fs::canonicalize(path)?)
}

fn read_json<T: for<'a> Deserialize<'a>>(path: &Path) -> Result<Option<T>, GivenError> {
    let content = match fs::read(path) {
        Ok(content) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed("read", path)(error).into()),
    };
    serde_json::from_slice(&content)
        .map(Some)
        .map_err(|source| GivenError::Unread {
            path: path.to_owned(),
            source,
        })
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), GivenError> {
    let content = serde_json::to_vec(value).map_err(|source| GivenError::Unread {
        path: path.to_owned(),
        source,
    })?;
    Ok(write_whole(path, &content)?)
}

fn names_in(folder: &Path) -> Result<Vec<std::ffi::OsString>, GivenError> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed("list", folder)(error).into()),
    };
    entries
        .map(|e| Ok(e.map_err(failed("list", folder))?.file_name()))
        .collect()
}

fn make(folder: &Path) -> Result<(), GivenError> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
        .map_err(failed("make", folder))?;
    Ok(())
}

/// Says why a box of `writer` could say what one of `reader` gets.
fn conflict(writer: &Noted, reader: &Noted) -> Result<(), GivenError> {
    for outer in writer.sources.iter().filter(|s| s.writable) {
        let folder = match open_written(&outer.real) {
            Ok(folder) => folder,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(failed("open", &outer.real)(error).into()),
        };
        for inner in &reader.sources {
            if leads(folder.as_fd(), &inner.path).map_err(failed("follow", &inner.path))? {
                return Err(GivenError::Conflict {
                    path: inner.path.clone(),
                    reader: reader.whose(),
                    through: outer.real.clone(),
                    writer: writer.whose(),
                });
            }
        }
    }
    Ok(())
}

/// Says why a box of `writer` could change a program of a body.
fn holds_program(writer: &Noted, body: &str, programs: &BodyPrograms) -> Result<(), GivenError> {
    for source in writer.sources.iter().filter(|s| s.writable) {
        let folder = match open_written(&source.real) {
            Ok(folder) => folder,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(failed("open", &source.real)(error).into()),
        };
        for program in programs.all() {
            for name in &program.names {
                if leads(folder.as_fd(), name).map_err(failed("follow", name))? {
                    return Err(GivenError::HoldsProgram {
                        through: source.real.clone(),
                        writer: writer.whose(),
                        of: program.of.clone(),
                        body: body.to_owned(),
                    });
                }
            }
        }
    }
    Ok(())
}

impl Machine {
    /// Keeps what a start gets, unless one box could then say what another one gets. `sources` are of
    /// files that are open already.
    pub fn give(
        &self,
        body: &Path,
        plugin: &str,
        instance: &str,
        sources: Vec<Source>,
    ) -> Result<Given, GivenError> {
        let _guard = self.guard()?;
        let noted = Noted {
            body: body_name(body)?,
            plugin: plugin.to_owned(),
            sources,
        };
        self.check_given(&noted)?;
        self.keep_given(&name_of(body, plugin, instance), noted)
    }

    /// What a plugin was given that runs already. `sources` are what its start names now, for when
    /// someone deleted the file: what runs has its folders all the same.
    pub fn take_up(
        &self,
        body: &Path,
        plugin: &str,
        instance: &str,
        sources: Vec<Source>,
    ) -> Result<Given, GivenError> {
        let _guard = self.guard()?;
        let name = name_of(body, plugin, instance);
        match read_json::<Noted>(&self.given_folder().join(&name))? {
            Some(noted) => {
                let file = self.hold_given(&name)?;
                Ok(Given {
                    plugin: noted.plugin,
                    sources: noted.sources,
                    file,
                })
            }
            None => self.keep_given(
                &name,
                Noted {
                    body: body_name(body)?,
                    plugin: plugin.to_owned(),
                    sources,
                },
            ),
        }
    }

    /// Deletes the file of a start of which nothing runs, waiting for at most `wait` for the last
    /// process of it. Whether it is gone.
    pub fn release(
        &self,
        body: &Path,
        plugin: &str,
        instance: &str,
        wait: Duration,
    ) -> Result<bool, GivenError> {
        let _guard = self.guard()?;
        self.drop_given(name_of(body, plugin, instance).as_ref(), wait)
    }

    /// Changes what is known of a body's programs, unless a box of another body that runs could
    /// change one of them.
    pub fn note_programs(
        &self,
        body: &Path,
        change: impl FnOnce(&mut BodyPrograms),
    ) -> Result<(), GivenError> {
        let _guard = self.guard()?;
        let name = body_name(body)?;
        let folder = self.folder().join("programs");
        let mut programs: BodyPrograms = read_json(&folder.join(&name))?.unwrap_or_default();
        change(&mut programs);
        self.each_given(|other| {
            if other.body == name {
                // The plugins of a body are looked at when they are started.
                return Ok(());
            }
            holds_program(other, &name, &programs)
        })?;
        make(&folder)?;
        write_json(&folder.join(&name), &programs)
    }

    fn given_folder(&self) -> PathBuf {
        self.folder().join("given")
    }

    fn hold_given(&self, name: &str) -> Result<File, GivenError> {
        let name = format!("given/{name}");
        let file = self.open(&name)?;
        lock(&file, FlockOperation::LockShared)
            .map_err(|error| self.refused("lock", &name, error))?;
        Ok(file)
    }

    fn keep_given(&self, name: &str, noted: Noted) -> Result<Given, GivenError> {
        self.note_written(&noted)?;
        make(&self.given_folder())?;
        write_json(&self.given_folder().join(name), &noted)?;
        let file = self.hold_given(name)?;
        Ok(Given {
            plugin: noted.plugin,
            sources: noted.sources,
            file,
        })
    }

    fn drop_given(&self, name: &std::ffi::OsStr, wait: Duration) -> Result<bool, GivenError> {
        let path = self.given_folder().join(name);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(failed("open", &path)(error).into()),
        };
        let until = Instant::now() + wait;
        loop {
            match lock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {
                    fs::remove_file(&path).map_err(failed("remove", &path))?;
                    return Ok(true);
                }
                Err(Errno::WOULDBLOCK) => {}
                Err(error) => return Err(failed("lock", &path)(error).into()),
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Looks at what each start was given of which something runs, and returns the first refusal.
    fn each_given(
        &self,
        look: impl Fn(&Noted) -> Result<(), GivenError>,
    ) -> Result<(), GivenError> {
        for name in names_in(&self.given_folder())? {
            if self.drop_given(&name, Duration::ZERO)? {
                continue;
            }
            let Some(other) = read_json::<Noted>(&self.given_folder().join(&name))? else {
                continue;
            };
            if let Err(refused) = look(&other)
                && !self.drop_given(&name, LATE_RELEASE)?
            {
                return Err(refused);
            }
        }
        Ok(())
    }

    /// Compares with itself, with all that runs, with the programs of the other bodies, and with what
    /// boxes wrote before.
    fn check_given(&self, noted: &Noted) -> Result<(), GivenError> {
        conflict(noted, noted)?;
        self.each_given(|other| {
            conflict(other, noted)?;
            conflict(noted, other)
        })?;
        self.check_programs(noted)?;
        self.check_written(noted)?;
        // The files were opened before all that, and a box that has ended since may have changed
        // until then what a name leads to. From here on none can.
        for source in &noted.sources {
            let real = fs::canonicalize(&source.path).map_err(failed("follow", &source.path))?;
            if real != source.real {
                return Err(GivenError::Changed {
                    path: source.path.clone(),
                    was: source.real.clone(),
                    is: real,
                });
            }
        }
        Ok(())
    }

    /// Refuses a folder to write in from which a box could change a program of another body.
    fn check_programs(&self, noted: &Noted) -> Result<(), GivenError> {
        let folder = self.folder().join("programs");
        for name in names_in(&folder)? {
            if name == OsStr::new(&noted.body) {
                continue;
            }
            let bodies = self.folder().parent().unwrap_or(Path::new("."));
            if !bodies
                .join(&name)
                .try_exists()
                .map_err(failed("look for", bodies))?
            {
                // The body was deleted.
                let gone = folder.join(&name);
                fs::remove_file(&gone).map_err(failed("remove", &gone))?;
                continue;
            }
            if let Some(programs) = read_json::<BodyPrograms>(&folder.join(&name))? {
                holds_program(noted, &name.to_string_lossy(), &programs)?;
            }
        }
        Ok(())
    }

    /// The list of all folders of the machine that a box could ever write in.
    fn written(&self) -> Result<Vec<PathBuf>, GivenError> {
        Ok(read_json(&self.folder().join("written"))?.unwrap_or_default())
    }

    fn note_written(&self, noted: &Noted) -> Result<(), GivenError> {
        let mut folders = self.written()?;
        let known = folders.len();
        for source in noted.sources.iter().filter(|s| s.writable) {
            if !folders.contains(&source.real) {
                folders.push(source.real.clone());
            }
        }
        if folders.len() == known {
            return Ok(());
        }
        write_json(&self.folder().join("written"), &folders)
    }

    /// Refuses a name that passes a link in a folder that a box could write in, also when that box has
    /// ended: it may have put the link there.
    fn check_written(&self, noted: &Noted) -> Result<(), GivenError> {
        for written in self.written()? {
            // What cannot be opened is on the way to nothing that could be.
            let Ok(folder) = open_written(&written) else {
                continue;
            };
            for source in &noted.sources {
                let link = link_in(folder.as_fd(), &source.path)
                    .map_err(failed("follow", &source.path))?;
                if let Some(link) = link {
                    return Err(GivenError::Link {
                        path: source.path.clone(),
                        link,
                    });
                }
            }
        }
        Ok(())
    }
}
