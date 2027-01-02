//! The places in the body's folder.

use std::path::{Path, PathBuf};

/// The folder of one body, and where the launcher has what in it.
#[derive(Clone, Debug)]
pub struct Layout {
    body: PathBuf,
}

macro_rules! places {
    ($($(#[$doc:meta])* $name:ident: $parts:literal;)*) => {
        impl Layout {
            $($(#[$doc])* #[must_use] pub fn $name(&self) -> PathBuf {
                self.body.join($parts)
            })*
        }
    };
}

places! {
    /// Everything of the launcher.
    launcher: "launcher";
    /// Held by the launcher that serves the body.
    lock: "launcher/lock";
    /// The random mark that holds the boxes' names.
    mark: "launcher/mark";
    /// What is made for the agent.
    agent: "launcher/agent";
    /// The home of commands.
    home: "launcher/agent/home";
    /// The folder that is made for the agent.
    made: "launcher/agent/folder";
    /// Its identity.
    made_id: "launcher/agent/folder-id";
    /// The outputs of commands.
    outputs: "launcher/outputs";
    /// The records of boxes.
    boxes: "launcher/boxes";
    /// What is kept of forgotten actions.
    forgotten: "launcher/forgotten";
    /// The records of plugins.
    plugins: "launcher/plugins";
    /// The launcher's own copies of the programs of plugins.
    programs: "launcher/programs";
    /// Where the socket that opens boxes is.
    door: "launcher/door";
    /// The logs of the body.
    logs: "logs";
}

impl Layout {
    /// The layout of the body in this folder. The folder above it holds the folders of all bodies on
    /// the machine.
    pub fn of(body: impl Into<PathBuf>) -> Self {
        Self { body: body.into() }
    }

    /// The body's folder.
    #[must_use]
    pub fn body(&self) -> &Path {
        &self.body
    }
}
