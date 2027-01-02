//! Where things are on their file systems, and where a name leads. A name and a path say little: a
//! link or a second mount shows one folder at another place.

use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, CWD, Mode, OFlags, ResolveFlags, StatxFlags, openat2, statx};
use rustix::io::Errno;

/// The most links that a name may lead through.
const MOST_LINKS: u32 = 40;

/// Opens a path only for its place, and only when no link is in it.
pub(crate) fn open_behind_no_link(path: &Path) -> io::Result<OwnedFd> {
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    Ok(openat2(
        CWD,
        path,
        flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?)
}

/// Where something is on its file system, whatever path it is mounted at.
struct Place {
    device: Vec<u8>,
    path: PathBuf,
}

struct Mounted {
    id: u64,
    point: PathBuf,
    place: Place,
}

/// Whether what `file` is, with all that is mounted below it, is, holds or is in the file or folder at
/// a path without links. The same folder may be mounted at a second path, so the file systems' own
/// paths are compared.
pub(crate) fn touches(file: BorrowedFd<'_>, other: &Path) -> io::Result<bool> {
    compare(file, other, |held, other| {
        held.starts_with(other) || other.starts_with(held)
    })
}

/// Whether the folder at a path without links is `file`, or in it or in what is mounted below it.
fn holds(file: BorrowedFd<'_>, folder: &Path) -> io::Result<bool> {
    compare(file, folder, |held, folder| folder.starts_with(held))
}

/// Asks of `file`, and of all that is mounted below it, how it lies to what is at a path.
fn compare(file: BorrowedFd<'_>, other: &Path, lies: fn(&Path, &Path) -> bool) -> io::Result<bool> {
    let mounts = mount_table()?;
    let root = open_behind_no_link(other)?;
    let (forbidden, _) = place_of(root.as_fd(), &mounts)?;
    let (own, path) = place_of(file, &mounts)?;
    let below = mounts
        .iter()
        .filter(|mounted| mounted.point != path && mounted.point.starts_with(&path))
        .map(|mounted| &mounted.place);
    let met = std::iter::once(&own)
        .chain(below)
        .any(|place| place.device == forbidden.device && lies(&place.path, &forbidden.path));
    // Two file systems may show one folder, which their paths do not tell.
    Ok(met || lies(&path, other))
}

/// The path on the machine of an open file.
pub(crate) fn path_of(file: BorrowedFd<'_>) -> io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// The place of an open file and its path on the machine.
fn place_of(file: BorrowedFd<'_>, mounts: &[Mounted]) -> io::Result<(Place, PathBuf)> {
    let path = path_of(file)?;
    // Its own fdinfo is closed to a process that keeps its memory to itself, as the launcher does.
    let stat = statx(file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
    let known = StatxFlags::from_bits_retain(stat.stx_mask).contains(StatxFlags::MNT_ID);
    let found = mounts
        .iter()
        .find(|mounted| known && mounted.id == stat.stx_mnt_id)
        .and_then(|mounted| {
            let below = path.strip_prefix(&mounted.point).ok()?;
            let mut at = mounted.place.path.clone();
            at.extend(below.components());
            Some(Place {
                device: mounted.place.device.clone(),
                path: at,
            })
        });
    match found {
        Some(place) => Ok((place, path)),
        None => Err(io::Error::other(format!(
            "{}: it is not known where it is mounted",
            path.display()
        ))),
    }
}

fn mount_table() -> io::Result<Vec<Mounted>> {
    std::fs::read("/proc/self/mountinfo")?
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            mounted(line).ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    "the table of mounts is not in the form the kernel documents",
                )
            })
        })
        .collect()
}

fn mounted(line: &[u8]) -> Option<Mounted> {
    let mut fields = line.split(|&byte| byte == b' ');
    let id = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
    let _parent = fields.next()?;
    let device = fields.next()?.to_vec();
    let root = unescaped(fields.next()?);
    let point = unescaped(fields.next()?);
    Some(Mounted {
        id,
        point,
        place: Place { device, path: root },
    })
}

/// Reads the four characters that the kernel writes as octal numbers.
fn unescaped(field: &[u8]) -> PathBuf {
    let mut out = Vec::with_capacity(field.len());
    let mut left = field;
    while let Some((&first, rest)) = left.split_first() {
        let (byte, used) = match left.get(..4) {
            Some(br"\040") => (b' ', 4),
            Some(br"\011") => (b'\t', 4),
            Some(br"\012") => (b'\n', 4),
            Some(br"\134") => (b'\\', 4),
            _ => (first, 1),
        };
        out.push(byte);
        left = left.get(used..).unwrap_or(rest);
    }
    PathBuf::from(OsString::from_vec(out))
}

/// One place on the way that a name leads.
#[derive(Debug, PartialEq, Eq)]
struct Step {
    path: PathBuf,
    /// What is there is a link.
    link: bool,
}

/// The places on the way that a name leads: each link, and at the end what the name is, or the first
/// place at which nothing is. Whoever may write in the folder of one of them says what the name leads
/// to. The folder of each has no link in it.
fn trail(name: &Path) -> io::Result<Vec<Step>> {
    let mut steps = Vec::new();
    let mut at = PathBuf::from("/");
    let mut left = parts(name);
    let mut links = 0;
    while let Some(part) = left.pop() {
        match part.as_bytes() {
            b"" | b"." => continue,
            b".." => {
                // What it leads to depends on what is here.
                steps.push(Step {
                    path: at.clone(),
                    link: false,
                });
                at.pop();
                continue;
            }
            _ => {}
        }
        let next = at.join(&part);
        let kind = match std::fs::symlink_metadata(&next) {
            Ok(found) => found.file_type(),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                steps.push(Step {
                    path: next,
                    link: false,
                });
                return Ok(steps);
            }
            Err(error) => return Err(error),
        };
        if !kind.is_symlink() {
            at = next;
            continue;
        }
        links += 1;
        if links > MOST_LINKS {
            return Err(Errno::LOOP.into());
        }
        let to = std::fs::read_link(&next)?;
        steps.push(Step {
            path: next,
            link: true,
        });
        if to.is_absolute() {
            at = PathBuf::from("/");
        }
        left.append(&mut parts(&to));
    }
    steps.push(Step {
        path: at,
        link: false,
    });
    Ok(steps)
}

/// The parts of a path between its slashes, the first one last.
fn parts(path: &Path) -> Vec<OsString> {
    path.as_os_str()
        .as_bytes()
        .split(|&byte| byte == b'/')
        .rev()
        .map(|part| OsStr::from_bytes(part).to_owned())
        .collect()
}

/// Whether whoever writes in `file` says what a name leads to.
pub(crate) fn leads(file: BorrowedFd<'_>, name: &Path) -> io::Result<bool> {
    Ok(step_in(file, name, |_| true)?.is_some())
}

/// The first link in `file` that a name passes.
pub(crate) fn link_in(file: BorrowedFd<'_>, name: &Path) -> io::Result<Option<PathBuf>> {
    step_in(file, name, |step| step.link)
}

fn step_in(
    file: BorrowedFd<'_>,
    name: &Path,
    counts: fn(&Step) -> bool,
) -> io::Result<Option<PathBuf>> {
    for step in trail(name)? {
        if !counts(&step) {
            continue;
        }
        if holds(file, step.path.parent().unwrap_or(&step.path))? {
            return Ok(Some(step.path));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_trail_has_each_link_and_where_it_ends() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let top = fs::canonicalize(temporary.path())?;
        for folder in ["real/bin", "a/b"] {
            fs::create_dir_all(top.join(folder))?;
        }
        fs::write(top.join("real/bin/p"), "")?;
        symlink(top.join("real"), top.join("a/absolute"))?;
        symlink("../absolute/bin/p", top.join("a/b/relative"))?;
        symlink("nowhere/p", top.join("a/gone"))?;
        symlink("loop", top.join("a/loop"))?;

        for (name, want) in [
            ("real/bin/p", &["real/bin/p"][..]),
            ("a/absolute/bin/p", &["a/absolute", "real/bin/p"]),
            (
                "a/b/relative",
                &["a/b/relative", "a/b", "a/absolute", "real/bin/p"],
            ),
            ("a/gone", &["a/gone", "a/nowhere"]),
        ] {
            let steps = trail(&top.join(name))?;
            for step in &steps {
                let link = fs::symlink_metadata(&step.path).is_ok_and(|found| found.is_symlink());
                assert_eq!(step.link, link, "{}", step.path.display());
            }
            let places: Vec<PathBuf> = steps.into_iter().map(|step| step.path).collect();
            let want: Vec<PathBuf> = want.iter().map(|path| top.join(path)).collect();
            assert_eq!(places, want, "{name}");
        }
        assert!(trail(&top.join("a/loop")).is_err());
        Ok(())
    }

    #[test]
    fn a_field_of_the_table_of_mounts_is_read_once() {
        assert_eq!(
            unescaped(br"/a\040b\011c\012d\134040e\x"),
            PathBuf::from("/a b\tc\nd\\040e\\x")
        );
    }
}
