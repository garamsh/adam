//! What a plugin's box and a command's box hold beside what every box has, and what a plugin is
//! handed.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::OwnedFd;
use std::path::Path;

use adam_box::{HOME_TARGET, Program, RUN_FOLDER, Wall, WallError};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2::StartPlugin;
use adam_contract::start::v1alpha1::{Endpoint, Start};
use adam_sluice::Opening;
use prost::Message as _;

use crate::{DiskError, Layout, Mounts, ProgramError, Programs, agent_folder, trusted};

/// Where a box has the outputs of all commands.
pub const OUTPUTS: &str = "outputs";
/// The name of the socket at which the one connection that may open boxes does so.
pub const BOXES_SOCKET: &str = "boxes.sock";

/// A place in `/run/adam` of a box.
fn run(name: &str) -> String {
    format!("{RUN_FOLDER}/{name}")
}

/// Why a box cannot be put together.
#[derive(Debug, thiserror::Error)]
pub enum PartsError {
    /// The wall refuses something.
    #[error("{what}{source}")]
    Wall {
        /// What it was for.
        what: &'static str,
        source: WallError,
    },
    /// Something the spec names cannot have the name it has.
    #[error("{0:?} does not name a socket of its own")]
    Socket(String),
    /// Nothing is writable while a program outside every box is not known.
    #[error("no box gets a folder to write in: {0}")]
    Unknown(String),
    #[error("the program: {0}")]
    Program(#[from] ProgramError),
    #[error(transparent)]
    Disk(#[from] DiskError),
    #[error("{what}: {source}")]
    Io {
        /// What it was for.
        what: &'static str,
        source: io::Error,
    },
}

fn io_for(what: &'static str) -> impl Fn(io::Error) -> PartsError {
    move |source| PartsError::Io { what, source }
}

/// Which file was put in for each socket of a spec, by its name on the machine.
pub type Sockets = BTreeMap<String, String>;

/// What boxes are put together with.
pub struct Parts<'a> {
    /// The launcher's folder.
    pub layout: &'a Layout,
    /// What no box gets.
    pub wall: &'a Wall,
    /// The store of programs.
    pub programs: &'a Programs,
    /// What runs outside every box, or why that is not all known.
    pub outside: Result<&'a [Program], &'a str>,
    /// Who the programs of a box run as.
    pub user: u32,
    /// Their group.
    pub group: u32,
}

impl Parts<'_> {
    /// All that a plugin's box holds.
    pub fn plugin(
        &self,
        start: &StartPlugin,
        opening: Option<&Opening>,
    ) -> Result<(Mounts, Sockets), PartsError> {
        let none = core::Box::default();
        let own = start.r#box.as_ref().unwrap_or(&none);
        let program = start.program.clone().unwrap_or_default();
        let mut mounts = Mounts::of_the_machine(self.user, self.group);
        self.folders(&mut mounts, &own.folders, Some(&program.path))?;
        self.opening(&mut mounts, opening)?;
        let mut sockets = Sockets::new();
        for socket in &own.sockets {
            let name = socket.name.as_str();
            if !crate::is_name(name)
                || ["gateway", "boxes"].contains(&name)
                || sockets.contains_key(&socket.source)
            {
                return Err(PartsError::Socket(name.to_owned()));
            }
            let source = Path::new(&socket.source);
            let file = self
                .wall
                .open(source, true)
                .map_err(|source| PartsError::Wall {
                    what: "a socket for the box: ",
                    source,
                })?;
            let stat = rustix::fs::fstat(&file)
                .map_err(|error| io_for("a socket for the box")(error.into()))?;
            sockets.insert(socket.source.clone(), file_id(stat.st_dev, stat.st_ino));
            mounts
                .source(&run(&format!("sockets/{name}")), source, file, false)
                .map_err(io_for("a socket for the box"))?;
        }
        if let Some(rules) = &start.command_box {
            self.folders(&mut mounts, &rules.folders, Some(&program.path))?;
            self.shared(&mut mounts)?;
            mounts
                .own(&run("boxes"), &self.layout.door(), false)
                .map_err(io_for("the door of the boxes"))?;
        }
        // The open file whose digest was looked at is the one that the box has and starts. It comes
        // last, so that nothing lies over it.
        let file = self
            .programs
            .open(Path::new(&program.path), &program.digest)?;
        mounts.open(&program.path, file.into(), false);
        Ok((mounts, sockets))
    }

    /// All that a command's box holds.
    pub fn command(
        &self,
        rules: &core::Box,
        opening: Option<&Opening>,
    ) -> Result<Mounts, PartsError> {
        let mut mounts = Mounts::of_the_machine(self.user, self.group);
        self.folders(&mut mounts, &rules.folders, None)?;
        self.opening(&mut mounts, opening)?;
        self.shared(&mut mounts)?;
        Ok(mounts)
    }

    /// What the boxes of commands and the box that opens them both have.
    fn shared(&self, mounts: &mut Mounts) -> Result<(), PartsError> {
        mounts
            .own(HOME_TARGET, &self.layout.home(), true)
            .map_err(io_for("the home"))?;
        mounts
            .own(&run(OUTPUTS), &self.layout.outputs(), false)
            .map_err(io_for("the outputs"))
    }

    fn folders(
        &self,
        mounts: &mut Mounts,
        folders: &[core::Folder],
        program: Option<&str>,
    ) -> Result<(), PartsError> {
        let refused = |source| PartsError::Wall {
            what: "a folder for the box: ",
            source,
        };
        let targets: Vec<&str> = folders.iter().map(|f| f.target.as_str()).collect();
        self.wall
            .check_targets(&targets, program)
            .map_err(|source| PartsError::Wall { what: "", source })?;
        let programs = match self.outside {
            Ok(programs) => programs,
            Err(why) if folders.iter().any(|f| f.writable && !f.source.is_empty()) => {
                return Err(PartsError::Unknown(why.to_owned()));
            }
            // Only a folder that a box writes in is held against them.
            Err(_) => &[],
        };
        for folder in folders {
            if folder.source.is_empty() {
                agent_folder(self.layout)?;
                mounts
                    .own(&folder.target, &self.layout.made(), folder.writable)
                    .map_err(io_for("the folder that is made for the agent"))?;
                continue;
            }
            let source = Path::new(&folder.source);
            let file = self
                .wall
                .open_folder(source, folder.writable, programs)
                .map_err(refused)?;
            mounts
                .source(&folder.target, source, file, folder.writable)
                .map_err(io_for("a folder for the box"))?;
        }
        Ok(())
    }

    fn opening(&self, mounts: &mut Mounts, opening: Option<&Opening>) -> Result<(), PartsError> {
        let Some(opening) = opening else {
            return Ok(());
        };
        mounts
            .own(&run("gateway"), &opening.folder, false)
            .map_err(io_for("the folder of the gateway's socket"))?;
        if !opening.ca.is_empty() {
            mounts.data(&run("ca.pem"), trusted(&opening.ca));
        }
        Ok(())
    }
}

/// Names a file on this machine. While a box has the file, no other gets the same name.
#[must_use]
pub fn file_id(device: u64, number: u64) -> String {
    format!("{device}:{number}")
}

/// Where a box has the socket of its gateway.
pub(crate) fn gateway_target(opening: &Opening) -> String {
    run(&format!("gateway/{}", opening.socket))
}

/// What a plugin is told on descriptor 5: what the core sent, with the endpoints of its box, which
/// the launcher alone says. `gateway` is where
/// the plugin finds the socket of its gateway, if it has one.
pub fn start_information(start: &StartPlugin, gateway: Option<&str>) -> io::Result<OwnedFd> {
    let mut told: Start = start.start.clone().unwrap_or_default();
    let sockets = start.r#box.iter().flat_map(|b| &b.sockets);
    let endpoint = |name: &str, path: String| Endpoint {
        name: name.to_owned(),
        path,
    };
    told.endpoints = sockets
        .map(|s| endpoint(&s.name, run(&format!("sockets/{}", s.name))))
        .collect();
    if let Some(gateway) = gateway {
        told.endpoints.push(endpoint("gateway", gateway.to_owned()));
    }
    if start.command_box.is_some() {
        told.endpoints
            .push(endpoint("boxes", run(&format!("boxes/{BOXES_SOCKET}"))));
    }
    adam_box::memory(&told.encode_to_vec())
}

/// Hands a key over: when the brain has read it, nobody can read it again. A plugin without a key
/// has a pipe too, an empty one, so that it never takes another file of its own with this number for
/// a key. The key fits in the pipe, which nobody reads yet.
pub fn key_pipe(key: &[u8]) -> io::Result<File> {
    let (from, mut to) = io::pipe()?;
    to.write_all(key)?;
    Ok(File::from(OwnedFd::from(from)))
}
