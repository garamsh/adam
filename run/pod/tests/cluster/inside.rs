//! The core of the Pod. It fills the folders that the containers share, and then has the plugins
//! run probes.

use std::fs;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::launcher::v1beta2 as wire;

use crate::core::{Core, PATIENCE, Said, order};
use crate::drive::{NEIGHBOUR, PROGRAM};

/// What a plugin that has all of a box reaches, and no more.
pub const HANDS: &[(&str, bool)] = &[
    ("IPv4", false),
    ("IPv4 datagram", false),
    ("IPv6", false),
    ("netlink", false),
    ("a pair of IPv4", false),
    ("clone into a namespace", false),
    ("clone3", false),
    ("unshare", false),
    ("setns", false),
    ("io_uring", false),
    ("shared memory", false),
    ("message queue", false),
    ("a semaphore", false),
    ("its own abstract socket", true),
    ("the abstract socket of another", false),
    ("the socket of the spec", true),
    ("the gateway", true),
    ("a signal to the wrapper", false),
    ("the shared folder /dev/shm", false),
    ("the key's file", false),
    ("the launcher's token", false),
    ("a folder that its spec does not name", false),
    ("writing in a folder to read", false),
    ("reading in a folder to read", true),
    ("writing in a folder to write", true),
    ("the CA", true),
    ("writing in /tmp", true),
    ("writing to /dev/null", true),
    ("a program of the system", true),
];

/// What the other one reaches, whose box is empty and whose container has none of those.
const EYES_OWN: &[&str] = &[
    "its own abstract socket",
    "writing in /tmp",
    "writing to /dev/null",
    "a program of the system",
];

fn write(path: &str, content: &str) {
    fs::write(path, content).expect("a file");
    fs::set_permissions(path, fs::Permissions::from_mode(0o640)).expect("its mode");
}

fn listen(path: &str) -> UnixListener {
    let listener = UnixListener::bind(path).expect("a socket");
    fs::set_permissions(path, fs::Permissions::from_mode(0o660)).expect("its mode");
    listener
}

struct Plugins {
    core: Core,
    starts: u32,
}

impl Plugins {
    /// Starts a probe, and again while the wrapper of its container is not there yet.
    fn start(
        &mut self,
        plugin: &str,
        probe: &[&str],
        change: impl Fn(&mut wire::StartPlugin),
    ) -> (String, Said) {
        let until = Instant::now() + 3 * PATIENCE;
        loop {
            self.starts += 1;
            let instance = format!("start-{}", self.starts);
            let mut order = order(PROGRAM, &instance, probe);
            order.plugin = plugin.to_owned();
            if plugin == "eyes" {
                order.r#box = Some(core_wire::Box::default());
            }
            change(&mut order);
            match self.core.try_start(order) {
                Ok(said) => return (instance, said),
                Err(why) => assert!(
                    why.contains("is not there") && Instant::now() < until,
                    "{plugin} does not start: {why}"
                ),
            }
            sleep(Duration::from_millis(200));
        }
    }

    /// Runs a probe of `hands` to its end, and returns what it said.
    fn ran(&mut self, probe: &[&str], change: impl Fn(&mut wire::StartPlugin)) -> Vec<String> {
        let (instance, mut said) = self.start("hands", probe, change);
        let lines = said.rest();
        assert_eq!(
            self.core.ended(&instance),
            core_wire::process_end::How::ExitStatus(7)
        );
        lines
    }
}

fn reached(what: &str, yes: bool) -> String {
    format!("{what}: {}", if yes { "yes" } else { "no" })
}

pub fn run() {
    write("/files/keys/model", "the-key\n");
    write("/files/ca/ca.pem", "a CA");
    write("/files/read/file", "read");
    write("/files/other/file", "other");
    let _node = listen("/files/sockets/node");
    let _gateway = listen("/files/gateway/gateway.sock");
    let mut plugins = Plugins {
        core: Core::connect(Path::new("/var/lib/adam/launcher.sock")),
        starts: 0,
    };
    let nothing = |_: &mut wire::StartPlugin| {};

    let (eyes, mut said) = plugins.start("eyes", &["share", NEIGHBOUR], nothing);
    assert_eq!(said.line(), "up");
    let neighbour = SocketAddr::from_abstract_name(NEIGHBOUR).expect("a name");
    UnixStream::connect_addr(&neighbour).expect("whoever has no wrapper reaches it");

    let own: Vec<String> = HANDS
        .iter()
        .map(|(what, yes)| reached(what, *yes))
        .collect();
    assert_eq!(plugins.ran(&["reach", NEIGHBOUR], nothing), own);
    plugins.core.end("eyes", &eyes, 0);

    let (eyes, mut said) = plugins.start("eyes", &["reach", NEIGHBOUR], nothing);
    let none: Vec<String> = HANDS
        .iter()
        .map(|(what, _)| reached(what, EYES_OWN.contains(what)))
        .collect();
    assert_eq!(said.rest(), none);
    plugins.core.ended(&eyes);

    let rights = plugins.ran(&["rights"], nothing);
    // The Pod has users of its own, so the wrapper limits the processes.
    assert!(rights.contains(&"processes: 4096".to_owned()), "{rights:?}");
    let brain = |order: &mut wire::StartPlugin| order.key = "model".to_owned();
    assert_eq!(plugins.ran(&["key"], brain), ["the-key"]);

    // The last one stays, for the probe that has no wrapper.
    let (eyes, mut said) = plugins.start("eyes", &["share", NEIGHBOUR], nothing);
    assert_eq!(said.line(), "up");
    let (stubborn, mut said) = plugins.start("hands", &["children"], nothing);
    assert_eq!(said.line(), "up");
    assert_eq!(
        plugins.core.end("hands", &stubborn, 300),
        core_wire::process_end::How::Signal(9)
    );
    assert_eq!(said.rest(), Vec::<String>::new());
    assert_eq!(plugins.core.runs(), [eyes]);
    println!("in the Pod: passed");
}
