//! A program under test that is started as a part: by the contract `adam.start.v1alpha1`, with its words on
//! descriptor 3, the urgent ones on 4, what it is started with on 5 and its keys on 6.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Seek, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use adam_contract::start::v1alpha1::{Endpoint, Start};
use command_fds::{CommandFdExt, FdMapping};
use prost::Message as _;

use crate::play::Core;
use crate::subject::Running;
use crate::way::Way;

/// What to start.
#[derive(Clone, Debug)]
pub struct Part {
    /// The executable.
    pub program: PathBuf,
    /// Its arguments.
    pub arguments: Vec<String>,
    /// `Start.settings`, each a text. `{folder}` in a value is the folder of the check.
    pub settings: BTreeMap<String, String>,
    /// Where the folder of a check is, for a part whose commands and files are on another machine: a
    /// program as [`crate::machine::Machine`] takes it.
    pub folder_shell: Option<PathBuf>,
}

impl Part {
    /// Starts it with these endpoints, and gives the core that it talks to.
    pub fn start(&self, folder: &Path, endpoints: &[(&str, &Path)]) -> io::Result<Core> {
        let (sure, its_sure) = UnixStream::pair()?;
        let (urgent, its_urgent) = UnixStream::pair()?;
        let within = folder.display().to_string();
        let fields = self.settings.iter().map(|(name, value)| {
            let kind = prost_types::value::Kind::StringValue(value.replace("{folder}", &within));
            (name.clone(), prost_types::Value { kind: Some(kind) })
        });
        let start = Start {
            name: "desk".to_owned(),
            settings: Some(prost_types::Struct {
                fields: fields.collect(),
            }),
            endpoints: endpoints
                .iter()
                .map(|(name, path)| Endpoint {
                    name: (*name).to_owned(),
                    path: path.display().to_string(),
                })
                .collect(),
            ..Start::default()
        };
        let child = Command::new(&self.program)
            .args(&self.arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .fd_mappings(vec![
                mapping(its_sure.into(), 3),
                mapping(its_urgent.into(), 4),
                mapping(file(&start.encode_to_vec())?, 5),
                mapping(file(&[])?, 6),
            ])
            .map_err(io::Error::other)?
            .spawn()?;
        Ok(Core::with(Running(child), Way::new(sure, urgent)?))
    }
}

fn mapping(parent_fd: OwnedFd, child_fd: i32) -> FdMapping {
    FdMapping {
        parent_fd,
        child_fd,
    }
}

/// A file with no name that holds these bytes, at its beginning.
fn file(bytes: &[u8]) -> io::Result<OwnedFd> {
    let mut file: File = tempfile::tempfile()?;
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file.into())
}
