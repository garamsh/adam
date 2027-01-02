//! What a body's launcher keeps and decides: what is started, what it is given, and what stays on
//! the disk, so that a launcher that was started anew can go on.

mod boxes;
mod checks;
mod cluster;
mod commands;
mod disk;
mod environment;
pub mod frames;
mod given;
mod identity;
mod layout;
mod logs;
mod machine;
mod mounts;
mod outside;
mod parts;
mod plugins;
mod programs;
mod serve;
mod service;

pub use checks::{
    MAX_KEY, Refused, Secrets, check_start, is_instance_name, is_name, is_plugin_name, new_door,
};
pub use cluster::{Cluster, Events, SOCKET_NAME, TOKEN_NAME};
pub use commands::{BoxName, CommandError, Commands};
pub use disk::DiskError;
pub use environment::{
    CA_TARGET, EnvironmentError, Reach, Secret, box_environment, box_needs_ca, command, plugin,
};
pub use given::{BodyPrograms, Given, GivenError, Source};
pub use identity::{agent_folder, own_mark};
pub use layout::Layout;
pub use machine::{Held, Machine, MachineError};
pub use mounts::{Mounts, trusted};
pub use outside::{UnknownProgram, program_of};
pub use parts::{
    BOXES_SOCKET, OUTPUTS, Parts, PartsError, Sockets, file_id, key_pipe, start_information,
};
pub use programs::{ProgramError, Programs};
pub use serve::Server;
pub use service::{Config, Happened, Service, ServiceError, Tell, waits};

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Every call of `stop::at` in the sources below `folder`.
    fn called(folder: &Path, found: &mut Vec<String>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                called(&path, found)?;
                continue;
            }
            let source = std::fs::read_to_string(&path)?;
            for (_, rest) in source
                .match_indices("stop::at(\"")
                .map(|(i, m)| source.split_at(i + m.len()))
            {
                found.extend(rest.split_once('"').map(|(point, _)| point.to_owned()));
            }
        }
        Ok(())
    }

    #[test]
    fn the_list_holds_each_stop_point_of_the_code_once() -> std::io::Result<()> {
        let mut found = Vec::new();
        called(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        )?;
        // The text that this test looks for is in this file, followed by nothing.
        found.retain(|point| point.contains('.'));
        found.sort();
        let mut listed: Vec<_> = include_str!("../stop-points").lines().collect();
        listed.sort_unstable();
        assert_eq!(found, listed);
        Ok(())
    }
}
