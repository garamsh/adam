//! The plugin: it says on its main socket what it finds.

#![expect(
    unsafe_code,
    reason = "what a plugin must not reach has no safe way to it"
)]

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{FromRawFd as _, RawFd};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::process::Command;
use std::time::Duration;

use rustix::net::{AddressFamily, SocketType, socket};

/// Where a plugin has what its spec names, and what its container holds.
pub const WORK: &str = "/run/adam/work";
pub const READ: &str = "/run/adam/read";

/// Takes over a descriptor that the probe was started with.
fn inherited(number: RawFd) -> File {
    // SAFETY: nothing else in this program owns a number that it was started with.
    unsafe { File::from_raw_fd(number) }
}

fn call(result: libc::c_long) -> bool {
    result != -1
}

pub fn run(args: &[String]) {
    let name = args.first().map_or("", String::as_str);
    // The main socket, or the output where no wrapper started it.
    let mut to: Box<dyn io::Write> = match name {
        "reach-bare" => Box::new(io::stdout()),
        _ => Box::new(inherited(3)),
    };
    let mut say = |line: &str| writeln!(to, "{line}").expect("say");
    match name {
        "environment" => {
            let mut variables: Vec<String> = std::env::vars()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            variables.sort();
            variables.iter().for_each(|line| say(line));
        }
        "descriptors" => {
            // Read whole, so that the folder it reads is not open any more when it looks at each.
            let numbers: Vec<String> = fs::read_dir("/proc/self/fd")
                .expect("the descriptors")
                .map(|entry| {
                    entry
                        .expect("one")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            let mut lines: Vec<String> = numbers
                .iter()
                .filter_map(|number| {
                    let link = fs::read_link(format!("/proc/self/fd/{number}")).ok()?;
                    let link = link.to_string_lossy().into_owned();
                    let kind = link.split(':').next().unwrap_or_default();
                    (!link.starts_with("/proc/")).then(|| format!("{number} {kind}"))
                })
                .collect();
            lines.sort();
            lines.iter().for_each(|line| say(line));
        }
        "key" | "information" => {
            let number = if name == "key" { 6 } else { 5 };
            let mut content = Vec::new();
            inherited(number).read_to_end(&mut content).expect("read");
            if name == "key" {
                say(&String::from_utf8_lossy(&content));
            } else {
                say(&format!("{content:?}"));
            }
        }
        "reach" | "reach-bare" => {
            let other = args.get(1).expect("the other socket");
            for (what, reached) in reach(other) {
                say(&format!("{what}: {}", if reached { "yes" } else { "no" }));
            }
        }
        "rights" => {
            let status = fs::read_to_string("/proc/self/status").expect("my status");
            let kept = ["CapPrm:", "CapEff:", "NoNewPrivs:", "Seccomp:"];
            for line in status
                .lines()
                .filter(|line| kept.iter().any(|k| line.starts_with(k)))
            {
                say(&line.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            let most = rustix::process::getrlimit(rustix::process::Resource::Nproc).maximum;
            say(&format!("processes: {}", most.unwrap_or_default()));
            let open = fs::File::open("/proc/1/mem").is_ok();
            say(&format!(
                "the wrapper's memory: {}",
                if open { "yes" } else { "no" }
            ));
        }
        "temporary" => {
            let left = fs::read_dir("/tmp").expect("/tmp").count();
            // A folder without the right to write, and a link out of /tmp.
            fs::create_dir_all("/tmp/left/behind").expect("folders");
            std::os::unix::fs::symlink(WORK, "/tmp/left/link").expect("a link");
            for folder in ["/tmp/left/behind", "/tmp/left"] {
                fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).expect("its mode");
            }
            say(&format!("{left} done"));
        }
        "children" => {
            // It and its child let SIGTERM go by, so that only the grace ends them.
            // SAFETY: to ignore a signal sets no code of this program as its handler.
            unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
            let mut child = Command::new("/bin/sleep").arg("60").spawn().expect("sleep");
            say("up");
            let _ = child.wait();
        }
        "leave" => {
            // It holds the main socket beyond the end of the plugin.
            #[expect(
                clippy::zombie_processes,
                reason = "the probe leaves it behind on purpose"
            )]
            Command::new("/bin/sh")
                .args(["-c", "exec sleep 60"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("sleep");
            say("left");
        }
        "share" => {
            let name = args.get(1).expect("a name");
            let address = SocketAddr::from_abstract_name(name).expect("a name");
            let _listener = UnixListener::bind_addr(&address).expect("an abstract socket");
            say("up");
            std::thread::sleep(Duration::from_secs(600));
        }
        "stay" => {
            say("up");
            std::thread::sleep(Duration::from_secs(60));
        }
        other => panic!("{other}: no probe"),
    }
}

fn makes(family: AddressFamily, kind: SocketType) -> bool {
    socket(family, kind, None).is_ok()
}

/// The kernel has no pair of these, which is another error than the filter's.
fn pair() -> bool {
    let mut ends = [0; 2];
    // SAFETY: a pair would go into the two numbers that the pointer has room for.
    let made = unsafe { libc::socketpair(libc::AF_INET, libc::SOCK_STREAM, 0, ends.as_mut_ptr()) };
    made == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EOPNOTSUPP)
}

fn writes(path: &str) -> bool {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .is_ok()
}

fn reads(path: &str) -> bool {
    fs::read(path).is_ok()
}

fn reach(other: &str) -> Vec<(&'static str, bool)> {
    let abstract_socket = |name: &str| SocketAddr::from_abstract_name(name).expect("a name");
    let own = format!("{other}-own-{}", std::process::id());
    let own = abstract_socket(&own);
    let listener = UnixListener::bind_addr(&own);
    let own_reached = listener.is_ok() && UnixStream::connect_addr(&own).is_ok();

    // A clone into a new user namespace. The child ends at once.
    let flags = libc::CLONE_NEWUSER | libc::SIGCHLD;
    // SAFETY: without a new stack the child has a copy of this one, and it only exits.
    let cloned = unsafe { libc::syscall(libc::SYS_clone, flags, 0, 0, 0, 0) };
    if cloned == 0 {
        // SAFETY: ends the child without running anything of this program.
        unsafe { libc::_exit(0) };
    }
    // SAFETY: a size of nothing is refused before anything is read; what tells is which refusal.
    let cloned3 = unsafe { libc::syscall(libc::SYS_clone3, 0, 0) };
    let clone3 = call(cloned3) || io::Error::last_os_error().raw_os_error() != Some(libc::ENOSYS);
    let mut parameters = [0_u64; 16];
    // SAFETY: a ring of one entry, described by a zeroed structure of the kernel's size or more.
    let ring = unsafe { libc::syscall(libc::SYS_io_uring_setup, 1, parameters.as_mut_ptr()) };
    // SAFETY: each makes an object of its own key and passes no memory but a name that ends in zero.
    let (memory, queue, semaphore) = unsafe {
        let memory = libc::shmget(libc::IPC_PRIVATE, 4096, 0o600);
        let queue = libc::msgget(libc::IPC_PRIVATE, 0o600);
        let semaphore = libc::semget(libc::IPC_PRIVATE, 1, 0o600);
        if memory >= 0 {
            libc::shmctl(memory, libc::IPC_RMID, std::ptr::null_mut());
        }
        if queue >= 0 {
            libc::msgctl(queue, libc::IPC_RMID, std::ptr::null_mut());
        }
        if semaphore >= 0 {
            libc::semctl(semaphore, 0, libc::IPC_RMID);
        }
        (memory >= 0, queue >= 0, semaphore >= 0)
    };
    // SAFETY: no flag and no file: refused for the file where the call itself is let through.
    let set = unsafe { libc::setns(-1, 0) };
    let setns = set == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EBADF);
    // SAFETY: signal 0 is sent to nobody; it tells whether one could be.
    let signal = unsafe { libc::kill(1, 0) } == 0;
    // SAFETY: unshares the file system attributes alone, which any process may.
    let unshared = unsafe { libc::unshare(libc::CLONE_FS) } == 0;

    vec![
        ("IPv4", makes(AddressFamily::INET, SocketType::STREAM)),
        (
            "IPv4 datagram",
            makes(AddressFamily::INET, SocketType::DGRAM),
        ),
        ("IPv6", makes(AddressFamily::INET6, SocketType::STREAM)),
        ("netlink", makes(AddressFamily::NETLINK, SocketType::RAW)),
        ("a pair of IPv4", pair()),
        ("clone into a namespace", cloned > 0),
        ("clone3", clone3),
        ("unshare", unshared),
        ("setns", setns),
        ("io_uring", ring >= 0),
        ("shared memory", memory),
        ("message queue", queue),
        ("a semaphore", semaphore),
        ("its own abstract socket", own_reached),
        (
            "the abstract socket of another",
            UnixStream::connect_addr(&abstract_socket(other)).is_ok(),
        ),
        (
            "the socket of the spec",
            UnixStream::connect("/run/adam/sockets/node").is_ok(),
        ),
        (
            "the gateway",
            UnixStream::connect("/run/adam/gateway/gateway.sock").is_ok(),
        ),
        ("a signal to the wrapper", signal),
        (
            "the shared folder /dev/shm",
            fs::read_dir("/dev/shm").is_ok(),
        ),
        ("the key's file", reads("/run/adam/keys/model")),
        ("the launcher's token", reads("/run/adam/launcher/token")),
        (
            "a folder that its spec does not name",
            fs::read_dir("/run/adam/gateway").is_ok(),
        ),
        (
            "writing in a folder to read",
            writes(&format!("{READ}/new")),
        ),
        (
            "reading in a folder to read",
            reads(&format!("{READ}/file")),
        ),
        (
            "writing in a folder to write",
            writes(&format!("{WORK}/new")),
        ),
        ("the CA", reads("/run/adam/ca/ca.pem")),
        ("writing in /tmp", writes("/tmp/new")),
        ("writing to /dev/null", writes("/dev/null")),
        (
            "a program of the system",
            Command::new("/bin/true")
                .status()
                .is_ok_and(|status| status.success()),
        ),
    ]
}
