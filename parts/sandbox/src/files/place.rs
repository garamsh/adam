//! Where a path leads, and the walk there that follows no link.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use adam_sdk::kinds::files::Reason;
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

use super::{Files, Refused, Root, Stop, stop};

/// Opens a folder to walk through it, which takes no right to read it.
const WALK: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

/// A root and the parts below it.
pub(super) struct Place<'a> {
    root: &'a Root,
    parts: Vec<String>,
}

/// An open folder and the path it was reached by.
pub(super) struct Folder {
    pub(super) fd: OwnedFd,
    pub(super) path: String,
}

impl Folder {
    /// The path of a name in the folder.
    pub(super) fn path_of(&self, name: &str) -> String {
        join(&self.path, name)
    }

    /// Brings the names in the folder to the disk.
    pub(super) fn sync(&self) -> Result<(), Errno> {
        fs::fsync(self.read()?)
    }

    /// The folder opened to be read.
    pub(super) fn read(&self) -> Result<OwnedFd, Errno> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        fs::openat(&self.fd, ".", flags, Mode::empty())
    }
}

impl AsFd for Folder {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

fn join(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}

/// `to` as seen from `folder`, with its `.` and `..` parts taken out by their words.
fn resolved(folder: &str, to: &str) -> String {
    let from = if to.starts_with('/') { "" } else { folder };
    let mut parts = Vec::new();
    for part in from.split('/').chain(to.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// What a name in an open folder is. A symbolic link is a failure that says where it leads.
pub(super) fn look(folder: &Folder, name: &str) -> Result<Stat, Stop> {
    let info = fs::statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(info.st_mode) != FileType::Symlink {
        return Ok(info);
    }
    let to = fs::readlinkat(folder, name, Vec::new())?;
    let leads_to = resolved(&folder.path, &to.to_string_lossy());
    let message = format!("{} is a symbolic link to {leads_to}", folder.path_of(name));
    Err(Refused::failed(Reason::Link(leads_to), message).into())
}

/// Opens a folder in an open folder, and with `make` makes it when it is not there.
pub(super) fn step(folder: &Folder, name: &str, make: bool) -> Result<Folder, Stop> {
    loop {
        let info = match look(folder, name) {
            Err(stop) if stop.is_missing() && make => {
                stop::at("folder.before");
                match fs::mkdirat(folder, name, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(Errno::EXIST) => folder.sync()?,
                    Err(errno) => return Err(errno.into()),
                }
                stop::at("folder.after");
                continue;
            }
            looked => looked?,
        };
        let path = folder.path_of(name);
        if FileType::from_raw_mode(info.st_mode) != FileType::Directory {
            let message = format!("{path} is not a folder");
            return Err(Refused::failed(Reason::WrongType, message).into());
        }
        match fs::openat(folder, name, WALK | OFlags::NOFOLLOW, Mode::empty()) {
            Ok(fd) => return Ok(Folder { fd, path }),
            // It was replaced since it was looked at.
            Err(Errno::LOOP | Errno::NOTDIR) => {}
            Err(Errno::NOENT) if make => {}
            Err(errno) => return Err(errno.into()),
        }
    }
}

impl Place<'_> {
    /// The whole path.
    pub(super) fn path(&self) -> String {
        let parts = self.parts.iter();
        parts.fold(self.root.path.clone(), |path, part| join(&path, part))
    }

    /// The last part, which a root alone has none of.
    pub(super) fn name(&self) -> Result<&str, Refused> {
        let folder = || Refused::failed(Reason::WrongType, format!("{} is a folder", self.path()));
        self.parts.last().map(String::as_str).ok_or_else(folder)
    }

    /// Opens the folder that holds the last part, or with `whole` the place itself. With `make` it
    /// makes the folders that are not there.
    pub(super) fn open(&self, whole: bool, make: bool) -> Result<Folder, Stop> {
        stop::watch(std::path::Path::new(&self.root.path));
        let mut folder = Folder {
            fd: fs::open(self.root.path.as_str(), WALK, Mode::empty())?,
            path: self.root.path.clone(),
        };
        let below = self.parts.len().saturating_sub(usize::from(!whole));
        for part in &self.parts[..below] {
            folder = step(&folder, part, make)?;
        }
        Ok(folder)
    }
}

impl Files {
    /// Where a path leads, by its words alone.
    pub(super) fn find(&self, name: &str) -> Result<Place<'_>, Refused> {
        let full = match name.starts_with('/') {
            true => name.to_owned(),
            false => join(&self.folder, name),
        };
        let mut parts = Vec::new();
        for part in full.split('/') {
            if part == "." || part == ".." || part.contains('\0') {
                let message = format!("{name:?}: a path has no part `.` or `..` and no zero byte");
                return Err(Refused::failed(Reason::NoRight, message));
            }
            if !part.is_empty() {
                parts.push(part);
            }
        }
        let whole = format!("/{}", parts.join("/"));
        let below = |root: &&Root| {
            let rest = whole.strip_prefix(root.path.trim_end_matches('/'))?;
            (rest.is_empty() || rest.starts_with('/') || whole == root.path).then_some(rest)
        };
        let root = self.roots.iter().filter(|root| below(root).is_some());
        let Some(root) = root.max_by_key(|root| root.path.len()) else {
            let message = format!("{whole} is outside the folders of this unit");
            return Err(Refused::failed(Reason::NoRight, message));
        };
        let rest = below(&root).unwrap_or_default();
        let parts = rest.split('/').filter(|part| !part.is_empty());
        Ok(Place {
            root,
            parts: parts.map(str::to_owned).collect(),
        })
    }

    /// [`Files::find`] for an action that changes something.
    pub(super) fn find_to_change(&self, name: &str) -> Result<Place<'_>, Refused> {
        let place = self.find(name)?;
        if !place.root.writable {
            let message = format!("{} can only be read", place.root.path);
            return Err(Refused::failed(Reason::NoRight, message));
        }
        place.name()?;
        Ok(place)
    }
}
