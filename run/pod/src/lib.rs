//! Adam in a Pod. The wrapper is the first process of a plugin container: the launcher of the Pod has
//! it start and end the plugin, which it keeps in. What a host relies on is in
//! `docs/architecture/computers.md`, "cluster".

mod enter;
mod mounts;
mod start;
mod sys;
mod wrapper;

use std::collections::BTreeMap;
use std::path::PathBuf;

pub use enter::{VERB, enter};
pub use wrapper::{WrapperError, run};

/// The name of the launcher's socket in the folder of each plugin container.
pub const SOCKET_NAME: &str = "launcher.sock";
/// The name of the file beside the socket with what the wrapper has to say.
pub const TOKEN_NAME: &str = "token";

/// How long each wait of a wrapper may take.
pub mod waits {
    use std::time::Duration;

    /// Before each new try to reach the launcher.
    pub const TRY_AGAIN: Duration = Duration::from_millis(200);
    /// The launcher's time to read a message.
    pub const WRITE_WITHIN: Duration = Duration::from_secs(10);
    /// The launcher's time to answer the first message.
    pub const WELCOME_WITHIN: Duration = Duration::from_secs(5);
    /// How long a container that is to stop waits for the core to end the plugin. It is less than
    /// the 30 s that a cluster gives a Pod.
    pub const STOP_WITHIN: Duration = Duration::from_secs(15);
    /// Between the two signals when the core did not end it.
    pub const STOP_GRACE: Duration = Duration::from_secs(5);
    /// How long a launcher may be there without an answer before the wrapper takes it that somebody
    /// keeps the two apart.
    pub const SHUT_OUT: Duration = Duration::from_secs(30);
}

/// What the wrapper of one container is given.
#[derive(Clone, Debug)]
pub struct Config {
    /// The only plugin that it starts.
    pub plugin: String,
    /// Where the launcher listens for this container. The token of the launcher is beside it.
    pub socket: PathBuf,
    /// The socket of the gateway. It is there when the box names hosts, and only then.
    pub gateway: Option<PathBuf>,
    /// The file with the CA of the gateway. Without one, a box with a secret does not start.
    pub ca: Option<PathBuf>,
    /// The files with the keys of model APIs, by name.
    pub keys: BTreeMap<String, PathBuf>,
    /// The program that becomes the plugin on the verb [`VERB`]: the wrapper's own.
    pub program: PathBuf,
    /// Places at which something of the image or of the runtime is mounted, beyond those that every
    /// runtime has.
    pub image: Vec<PathBuf>,
    /// See [`waits::SHUT_OUT`].
    pub shut_out: std::time::Duration,
}
