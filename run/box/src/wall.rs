//! What a box is never given: the folders of the bodies, a way to change a program that runs outside
//! every box, and a place that every box has for itself.

use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{FileType, fstat};
use serde::{Deserialize, Serialize};

use crate::place;
use crate::{Content, Mount};

/// Where a box has what the launcher puts in it.
pub const RUN_FOLDER: &str = "/run/adam";

/// Where a box has the home of its programs.
pub const HOME_TARGET: &str = "/home/agent";

/// The places in a box that a spec cannot put a folder at, in or over.
const TAKEN: [&str; 12] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/etc", "/proc", "/dev",
    "/sys", RUN_FOLDER,
];

/// A program that runs outside every box. What could change what its names lead to could leave every
/// box.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    /// Says whose it is.
    pub of: String,
    /// The paths by which it is started, or could be the next time.
    pub names: Vec<PathBuf>,
}

/// Why the wall does not let something into a box.
#[derive(Debug, thiserror::Error)]
pub enum WallError {
    /// A source of a spec is relative.
    #[error("{}: not an absolute path", .0.display())]
    Relative(PathBuf),
    /// A source of a spec is not what was asked for.
    #[error("{}: not {kind}", source_path.display())]
    Kind {
        /// The source.
        source_path: PathBuf,
        /// What it should have been.
        kind: &'static str,
    },
    /// A source of a spec reaches the folder of the bodies.
    #[error("{}: it is, holds or is in the folder of the bodies, and what reaches a body's socket has every right on it", .0.display())]
    Bodies(PathBuf),
    /// The name of a source passes a link that a body's commands may change.
    #[error("{}: it passes the link {} in the folder of the bodies", source_path.display(), link.display())]
    Link {
        /// The source.
        source_path: PathBuf,
        /// The link.
        link: PathBuf,
    },
    /// A box would write where it says what a program outside every box is.
    #[error("{}: a box may not write in the folder that holds the program of {}, or a link to it, since that runs in no box", source_path.display(), of.join(" and of "))]
    Program {
        /// The source.
        source_path: PathBuf,
        /// Whose the programs are.
        of: Vec<String>,
    },
    /// A target of a spec is not one a box can have.
    #[error("{0:?} is not a clean absolute path in a box")]
    Unclean(String),
    /// A target of a spec is where a box has something else.
    #[error("a folder cannot be put at {target}{why}")]
    Target {
        /// The target.
        target: String,
        /// What is there, as the end of the sentence.
        why: String,
    },
    /// The kernel did not answer.
    #[error("{}: {error}", path.display())]
    Io {
        /// What was asked about.
        path: PathBuf,
        /// What came instead.
        #[source]
        error: io::Error,
    },
}

/// Keeps the folders of the bodies out of every box.
#[derive(Debug)]
pub struct Wall {
    /// The folder that holds those of all bodies, with no link in its path.
    bodies: PathBuf,
    /// That folder by the name that the launcher was given.
    named: PathBuf,
}

impl Wall {
    /// The wall of the launcher of the body whose folder is `body`.
    ///
    /// # Errors
    ///
    /// When the folder that holds `body` cannot be found.
    pub fn new(body: &Path) -> Result<Self, WallError> {
        let named = cleaned(body);
        let named = named.parent().unwrap_or(&named).to_owned();
        let beside = body.parent().unwrap_or(body);
        let bodies = std::fs::canonicalize(beside).map_err(|error| at(beside, error))?;
        Ok(Self { bodies, named })
    }

    /// Opens a folder, or a socket, of a spec once, behind all links, and refuses one that breaks the
    /// rule. What is mounted is the open file, so it does not matter what its name leads to later.
    ///
    /// # Errors
    ///
    /// When it is refused or cannot be opened.
    pub fn open(&self, source: &Path, socket: bool) -> Result<OwnedFd, WallError> {
        if !source.is_absolute() {
            return Err(WallError::Relative(source.to_owned()));
        }
        let failed = |error| at(source, error);
        let real = std::fs::canonicalize(source).map_err(failed)?;
        let file = place::open_behind_no_link(&real).map_err(failed)?;
        let stat = fstat(&file).map_err(|error| failed(error.into()))?;
        let kind = FileType::from_raw_mode(stat.st_mode);
        let refused = |kind| WallError::Kind {
            source_path: source.to_owned(),
            kind,
        };
        if socket && kind != FileType::Socket {
            return Err(refused("a socket"));
        }
        if !socket && kind != FileType::Directory {
            return Err(refused("a folder"));
        }
        if place::touches(file.as_fd(), &self.bodies).map_err(failed)? {
            return Err(WallError::Bodies(source.to_owned()));
        }
        // A body's commands may write in some of its folder, so a name may not pass a link there.
        let bodies = place::open_behind_no_link(&self.bodies).map_err(failed)?;
        match place::link_in(bodies.as_fd(), source).map_err(failed)? {
            Some(link) => Err(WallError::Link {
                source_path: source.to_owned(),
                link,
            }),
            None => Ok(file),
        }
    }

    /// Opens a folder of a spec as [`Wall::open`] does. One that a box may write in holds none of the
    /// `programs`, and nothing that a name of one leads through.
    ///
    /// # Errors
    ///
    /// When it is refused or cannot be opened.
    pub fn open_folder(
        &self,
        source: &Path,
        writable: bool,
        programs: &[Program],
    ) -> Result<OwnedFd, WallError> {
        let file = self.open(source, false)?;
        if !writable {
            return Ok(file);
        }
        let mut held = Vec::new();
        for program in programs {
            for name in &program.names {
                if place::leads(file.as_fd(), name).map_err(|error| at(source, error))? {
                    held.push(program.of.clone());
                    break;
                }
            }
        }
        if held.is_empty() {
            Ok(file)
        } else {
            Err(WallError::Program {
                source_path: source.to_owned(),
                of: held,
            })
        }
    }

    /// Refuses folders at places that a box has for something else. `program` is what runs in the box,
    /// `None` when that is a command.
    ///
    /// # Errors
    ///
    /// At the first target that is refused.
    pub fn check_targets(&self, targets: &[&str], program: Option<&str>) -> Result<(), WallError> {
        for (number, &target) in targets.iter().enumerate() {
            let path = Path::new(target);
            if !path.is_absolute()
                || cleaned(path).as_os_str() != OsStr::new(target)
                || target.contains('\0')
            {
                return Err(WallError::Unclean(target.to_owned()));
            }
            let refused = |why: String| {
                Err(WallError::Target {
                    target: target.to_owned(),
                    why,
                })
            };
            if TAKEN.iter().any(|taken| overlap(path, Path::new(taken))) {
                return refused(", where every box has something else".to_owned());
            }
            if program.is_some_and(|program| overlap(path, Path::new(program))) {
                return refused(", where the box has its program".to_owned());
            }
            if overlap(path, &self.bodies) || overlap(path, &self.named) {
                return refused(", the place of the folder of the bodies".to_owned());
            }
            if target == "/tmp" || overlap(path, Path::new(HOME_TARGET)) {
                return refused(", which every box has for itself".to_owned());
            }
            // A box that may write in the outer one could swap the place of the inner one for a link.
            let earlier = targets.iter().take(number);
            if let Some(other) = earlier
                .into_iter()
                .find(|other| overlap(path, Path::new(other)))
            {
                return refused(format!(" beside one at {other}"));
            }
        }
        Ok(())
    }
}

/// The files of `/etc` that the launcher writes itself, for programs that run as `user` and `group`.
#[must_use]
pub fn machine_files(user: u32, group: u32) -> [Mount<'static>; 4] {
    [
        (
            "/etc/passwd",
            format!("agent:x:{user}:{group}:agent:{HOME_TARGET}:/bin/sh\n"),
        ),
        ("/etc/group", format!("agent:x:{group}:\n")),
        (
            "/etc/hosts",
            "127.0.0.1 localhost\n::1 localhost\n".to_owned(),
        ),
        (
            "/etc/nsswitch.conf",
            "passwd: files\ngroup: files\nhosts: files\n".to_owned(),
        ),
    ]
    .map(|(target, text)| Mount {
        target: target.to_owned(),
        content: Content::Data(text.into_bytes()),
    })
}

fn at(path: &Path, error: io::Error) -> WallError {
    WallError::Io {
        path: path.to_owned(),
        error,
    }
}

/// Whether one path is the other or in it. Both are clean.
fn overlap(one: &Path, other: &Path) -> bool {
    one.starts_with(other) || other.starts_with(one)
}

/// The path without `.`, `..` and needless slashes, by its text alone.
fn cleaned(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) => {}
                _ => out.push(".."),
            },
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(OsStr::from_bytes(b"."));
    }
    out
}
