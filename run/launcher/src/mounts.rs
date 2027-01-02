//! What one box holds, collected before the start. The files are kept open, and these are what is
//! mounted, whatever their names lead to by then.

use std::io;
use std::os::fd::{AsFd as _, AsRawFd as _, OwnedFd};
use std::path::{Path, PathBuf};

use adam_box::{Content, Mount, machine_files, open_behind_no_link};

use crate::Source;

/// The files in which a machine keeps the CAs it trusts. The first that is there counts.
const ROOTS: [&str; 4] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

/// A box's CA with those of the machine.
#[must_use]
pub fn trusted(ca: &[u8]) -> Vec<u8> {
    let mut out = ca.to_vec();
    out.push(b'\n');
    if let Some(roots) = ROOTS.iter().find_map(|path| std::fs::read(path).ok()) {
        out.extend(roots);
    }
    out
}

enum Held {
    Open { file: OwnedFd, writable: bool },
    Data(Vec<u8>),
}

/// What one box holds, in the order in which it is put in.
#[derive(Default)]
pub struct Mounts {
    list: Vec<(String, Held)>,
    sources: Vec<Source>,
}

impl Mounts {
    /// With the files of `/etc` that the launcher writes itself.
    #[must_use]
    pub fn of_the_machine(user: u32, group: u32) -> Self {
        let mut mounts = Self::default();
        for file in machine_files(user, group) {
            if let Content::Data(data) = file.content {
                mounts.data(&file.target, data);
            }
        }
        mounts
    }

    /// Puts in an open file or folder.
    pub fn open(&mut self, target: &str, file: OwnedFd, writable: bool) {
        self.list
            .push((target.to_owned(), Held::Open { file, writable }));
    }

    /// Puts in something that a spec names on the machine, and that was opened by that name.
    pub fn source(
        &mut self,
        target: &str,
        name: &Path,
        file: OwnedFd,
        writable: bool,
    ) -> io::Result<()> {
        let real: PathBuf = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        self.sources.push(Source {
            path: name.to_owned(),
            real,
            writable,
        });
        self.open(target, file, writable);
        Ok(())
    }

    /// Puts in something that the launcher made itself.
    pub fn own(&mut self, target: &str, path: &Path, writable: bool) -> io::Result<()> {
        let file = open_behind_no_link(path)?;
        self.open(target, file, writable);
        Ok(())
    }

    /// Puts in a small read-only file.
    pub fn data(&mut self, target: &str, data: Vec<u8>) {
        self.list.push((target.to_owned(), Held::Data(data)));
    }

    /// What of the machine is in it, as the spec names it.
    #[must_use]
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    /// The mounts of the box.
    #[must_use]
    pub fn list(&self) -> Vec<Mount<'_>> {
        self.list
            .iter()
            .map(|(target, held)| Mount {
                target: target.clone(),
                content: match held {
                    Held::Open { file, writable } => Content::Open {
                        file: file.as_fd(),
                        writable: *writable,
                    },
                    Held::Data(data) => Content::Data(data.clone()),
                },
            })
            .collect()
    }
}
