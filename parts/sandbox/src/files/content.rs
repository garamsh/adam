//! `read`, `write` and `remove`: what is decided on the digest of a file.

use std::fs::File;
use std::io::{ErrorKind, Read as _, Write as _};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adam_sdk::key::Key;
use adam_sdk::kinds::files::{Done, From, Reason};
use bytes::Bytes;
use rustix::fs::{self, AtFlags, FileType, Gid, Mode, OFlags, Stat};
use rustix::io::Errno;
use sha2::{Digest as _, Sha256};

use super::{Files, MAX_CONTENT, Refused, Stop};
use super::{
    place::{Folder, Place, look},
    stop,
};

/// How often a file that changes while it is worked on is taken up again.
const TRIES: usize = 5;
/// More than the time between two stamps that a kernel gives to changes. Two changes within one may
/// have the same stamp.
const TICK: Duration = Duration::from_millis(12);

/// What a file was when its digest was made.
struct Seen {
    digest: Bytes,
    info: Stat,
}

/// Whether nothing changed a file between the two.
fn same(was: &Stat, is: &Stat) -> bool {
    (
        was.st_dev,
        was.st_ino,
        was.st_size,
        was.st_ctime,
        was.st_ctime_nsec,
    ) == (
        is.st_dev,
        is.st_ino,
        is.st_size,
        is.st_ctime,
        is.st_ctime_nsec,
    )
}

fn system(error: &std::io::Error) -> Errno {
    Errno::from_io_error(error).unwrap_or(Errno::IO)
}

/// Opens the regular file that a name in an open folder is.
fn open(folder: &Folder, name: &str) -> Result<(File, Stat), Stop> {
    let wrong = || {
        let message = format!("{} is not a file", folder.path_of(name));
        Stop::from(Refused::failed(Reason::WrongType, message))
    };
    loop {
        let info = look(folder, name)?;
        if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile {
            return Err(wrong());
        }
        // A pipe that took its place meanwhile does not hold up the open.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match fs::openat(folder, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::LOOP) => continue,
            Err(errno) => return Err(errno.into()),
        };
        let info = fs::fstat(&fd)?;
        if FileType::from_raw_mode(info.st_mode) == FileType::RegularFile {
            return Ok((File::from(fd), info));
        }
    }
}

/// Waits until a change from now on gives a file another stamp than it has. `false` when the file
/// changed meanwhile.
fn settle(file: &File, info: &Stat) -> Result<bool, Errno> {
    let stamp = Duration::new(
        info.st_ctime.try_into().unwrap_or(0),
        info.st_ctime_nsec.try_into().unwrap_or(0),
    );
    let age = SystemTime::now().duration_since(UNIX_EPOCH + stamp);
    if age.is_ok_and(|age| age >= TICK) {
        return Ok(true);
    }
    thread::sleep(TICK);
    Ok(same(info, &fs::fstat(file)?))
}

/// Reads a part of a file and the digest of the whole, both from one read of it. A change that
/// begins during the read is seen by the stamp, and the file is read again. One write that was under
/// way before may be seen halfway: a kernel stamps a write when it begins, not while it copies.
fn read(folder: &Folder, name: &str, offset: u64, most: u64) -> Result<(Seen, Vec<u8>), Stop> {
    let mut buffer = vec![0; 64 << 10];
    for _ in 0..TRIES {
        let (mut file, info) = open(folder, name)?;
        if !settle(&file, &info)? {
            continue;
        }
        let mut hash = Sha256::new();
        let (mut skip, mut kept) = (offset, Vec::new());
        loop {
            let n = match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(system(&error).into()),
            };
            hash.update(&buffer[..n]);
            let skipped = usize::try_from(skip).map_or(n, |skip| skip.min(n));
            skip -= skipped as u64;
            let room = usize::try_from(most).unwrap_or(usize::MAX) - kept.len();
            kept.extend_from_slice(&buffer[skipped..n][..room.min(n - skipped)]);
        }
        if same(&info, &fs::fstat(&file)?) {
            let digest = Bytes::copy_from_slice(&hash.finalize());
            return Ok((Seen { digest, info }, kept));
        }
    }
    let message = format!("{} is being changed all the time", folder.path_of(name));
    Err(Refused::failed(Reason::Unspecified, message).into())
}

/// Waits for the writes to a file that are under way, so that a change is not decided on a half of
/// one. Setting the rights a file has takes the lock that a write holds while it copies. A file of
/// another user is not waited for. A store through a mapping takes no such lock.
fn after_writes(folder: &Folder, name: &str) -> Result<(), Stop> {
    let (file, info) = match open(folder, name) {
        Err(stop) if stop.is_missing() => return Ok(()),
        opened => opened?,
    };
    if info.st_uid == rustix::process::geteuid().as_raw() {
        fs::fchmod(&file, Mode::from_raw_mode(info.st_mode & 0o7777))?;
    }
    Ok(())
}

/// What is at a name now, once the writes to it have ended. `None` when nothing is.
fn now(folder: &Folder, name: &str) -> Result<Option<Seen>, Stop> {
    after_writes(folder, name)?;
    match read(folder, name, 0, 0) {
        Ok((seen, _)) => Ok(Some(seen)),
        Err(stop) if stop.is_missing() => Ok(None),
        Err(stop) => Err(stop),
    }
}

fn other_content(there: Bytes, message: &str) -> Refused {
    Refused::failed(Reason::OtherContent(there), message)
}

const CHANGED: &str = "the file is not at the content that was named";

impl Files {
    pub(super) fn read(&self, path: &str, offset: u64, most: u64) -> Result<Done, Refused> {
        if most > MAX_CONTENT {
            let message = format!("at most {MAX_CONTENT} bytes are read at once");
            return Err(Refused::failed(Reason::TooLarge, message));
        }
        let most = if most == 0 { MAX_CONTENT } else { most };
        let place = self.find(path)?;
        let name = place.name()?;
        let done = || -> Result<Done, Stop> {
            let folder = place.open(false, false)?;
            let (seen, content) = read(&folder, name, offset, most)?;
            Ok(Done::Read {
                content: content.into(),
                digest: seen.digest,
                size: seen.info.st_size.try_into().unwrap_or(0),
            })
        };
        done().map_err(|stop| stop.at(&place.path()))
    }

    pub(super) fn write(
        &self,
        key: &Key,
        path: &str,
        from: &From,
        to: &[u8],
        content: &[u8],
    ) -> Result<Done, Refused> {
        if Sha256::digest(content).as_slice() != to {
            let message = "`to` is not the digest of the content";
            return Err(Refused::Invalid(message.to_owned()));
        }
        if *from == From::Unsaid {
            let message = "it is not said what has to be there now";
            return Err(Refused::Invalid(message.to_owned()));
        }
        if content.len() as u64 > MAX_CONTENT {
            let message = format!("at most {MAX_CONTENT} bytes are written at once");
            return Err(Refused::failed(Reason::TooLarge, message));
        }
        let place = self.find_to_change(path)?;
        let beside = format!(".adam-{key}");
        write(&place, &beside, from, to, content).map_err(|stop| stop.at(&place.path()))
    }

    pub(super) fn remove(&self, path: &str, digest: &[u8]) -> Result<Done, Refused> {
        let place = self.find_to_change(path)?;
        remove(&place, digest).map_err(|stop| stop.at(&place.path()))
    }
}

fn write(
    place: &Place<'_>,
    beside: &str,
    from: &From,
    to: &[u8],
    content: &[u8],
) -> Result<Done, Stop> {
    let absent = *from == From::Absent;
    let folder = match place.open(false, absent) {
        Err(stop) if stop.is_missing() => {
            return Err(other_content(Bytes::new(), "nothing is there").into());
        }
        opened => opened?,
    };
    let name = place.name()?;
    for _ in 0..TRIES {
        let there = now(&folder, name)?;
        if there.as_ref().is_some_and(|there| there.digest == to) {
            return Ok(Done::Write { was_there: true });
        }
        let expected = match (&there, from) {
            (None, From::Absent) => true,
            (Some(there), From::Digest(digest)) => there.digest == *digest,
            _ => false,
        };
        if !expected {
            let digest = there.map_or_else(Bytes::new, |there| there.digest);
            return Err(other_content(digest, CHANGED).into());
        }
        if replace(&folder, name, beside, content, there.as_ref())? {
            return Ok(Done::Write { was_there: false });
        }
        // It changed meanwhile, so what is there now decides.
    }
    let message = format!("{} is being changed all the time", place.path());
    Err(Refused::failed(Reason::Unspecified, message).into())
}

fn unlink_if_there(folder: &Folder, name: &str) -> Result<(), Errno> {
    match fs::unlinkat(folder, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(errno) => Err(errno),
    }
}

/// Writes the content beside the file and brings it to its name in one step. `false` when the file
/// is not what it was any more.
fn replace(
    folder: &Folder,
    name: &str,
    beside: &str,
    content: &[u8],
    was: Option<&Seen>,
) -> Result<bool, Stop> {
    let mode = was.map_or(0o666, |was| was.info.st_mode & 0o7777);
    if let Some(was) = was {
        let euid = rustix::process::geteuid().as_raw();
        if mode & 0o200 == 0 || was.info.st_uid != euid {
            return Err(Errno::ACCESS.into());
        }
    }
    unlink_if_there(folder, beside)?;
    stop::at("beside.before");
    let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = fs::openat(folder, beside, flags, Mode::from_raw_mode(mode & 0o777))?;
    let put = || -> Result<bool, Stop> {
        let mut file = File::from(fd);
        file.write_all(content).map_err(|error| system(&error))?;
        if let Some(was) = was {
            // Changing the group takes away some rights, so the rights come after it.
            fs::fchown(&file, None, Some(Gid::from_raw(was.info.st_gid)))?;
            fs::fchmod(&file, Mode::from_raw_mode(mode))?;
        }
        file.sync_all().map_err(|error| system(&error))?;
        stop::at("beside.after");
        let Some(was) = was else {
            // A link fails where a rename would replace what came meanwhile.
            stop::at("link.before");
            return match fs::linkat(folder, beside, folder, name, AtFlags::empty()) {
                Ok(()) => {
                    folder.sync()?;
                    stop::at("link.after");
                    Ok(true)
                }
                Err(Errno::EXIST) => Ok(false),
                Err(errno) => Err(errno.into()),
            };
        };
        match look(folder, name) {
            Err(stop) if stop.is_missing() => return Ok(false),
            Ok(is) if !same(&was.info, &is) => return Ok(false),
            looked => looked?,
        };
        stop::at("rename.before");
        fs::renameat(folder, beside, folder, name)?;
        folder.sync()?;
        stop::at("rename.after");
        Ok(true)
    };
    let put = put();
    // The name is gone when it became the file's.
    let removed = unlink_if_there(folder, beside);
    let put = put?;
    removed?;
    Ok(put)
}

fn remove(place: &Place<'_>, digest: &[u8]) -> Result<Done, Stop> {
    let gone = Done::Remove { was_gone: true };
    let folder = match place.open(false, false) {
        Err(stop) if stop.is_missing() => return Ok(gone),
        opened => opened?,
    };
    let name = place.name()?;
    for _ in 0..TRIES {
        let Some(there) = now(&folder, name)? else {
            return Ok(gone);
        };
        if there.digest != digest {
            return Err(other_content(there.digest, CHANGED).into());
        }
        if !look(&folder, name).is_ok_and(|is| same(&there.info, &is)) {
            continue;
        }
        stop::at("remove.before");
        fs::unlinkat(&folder, name, AtFlags::empty())?;
        folder.sync()?;
        stop::at("remove.after");
        return Ok(Done::Remove { was_gone: false });
    }
    let message = format!("{} is being changed all the time", place.path());
    Err(Refused::failed(Reason::Unspecified, message).into())
}
