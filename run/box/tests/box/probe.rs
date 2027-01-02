//! What a program in a box tries, and prints of it.

use std::ffi::CString;
use std::io::{self, IoSlice, IoSliceMut, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::OwnedFd;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};

const GET_KEYRING_ID: libc::c_long = 0;
const JOIN_SESSION_KEYRING: libc::c_long = 1;
const LINK: libc::c_long = 8;
const UNLINK: libc::c_long = 9;
const SEARCH: libc::c_long = 10;
const READ: libc::c_long = 11;
const SESSION: libc::c_long = -3;
const USER: libc::c_long = -4;

fn checked(result: libc::c_long) -> io::Result<libc::c_long> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn errno(error: &io::Error) -> i32 {
    error.raw_os_error().unwrap_or_default()
}

fn keyctl(
    operation: libc::c_long,
    first: libc::c_long,
    second: libc::c_long,
) -> io::Result<libc::c_long> {
    // SAFETY: these operations take numbers only.
    checked(unsafe { libc::syscall(libc::SYS_keyctl, operation, first, second, 0) })
}

fn add_key(name: &str, value: &str, keyring: libc::c_long) -> io::Result<libc::c_long> {
    let name = CString::new(name)?;
    // SAFETY: the three pointers lead to what their lengths and zero bytes say.
    checked(unsafe {
        libc::syscall(
            libc::SYS_add_key,
            c"user".as_ptr(),
            name.as_ptr(),
            value.as_ptr(),
            value.len(),
            keyring,
        )
    })
}

/// A key of the person in the keyring of the user and one of the same name in the session's.
pub(crate) struct Keys {
    pub(crate) of_the_user: libc::c_long,
    key: libc::c_long,
}

impl Keys {
    /// For the calling thread and what it starts: it gets a session keyring of its own.
    pub(crate) fn add(name: &str) -> io::Result<Self> {
        // SAFETY: the call takes numbers only.
        let of_the_user =
            checked(unsafe { libc::syscall(libc::SYS_keyctl, GET_KEYRING_ID, USER, 1) })?;
        let key = add_key(name, "of the user", USER)?;
        keyctl(JOIN_SESSION_KEYRING, 0, 0)?;
        add_key(name, "of the session", SESSION)?;
        Ok(Self { of_the_user, key })
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        let _ = keyctl(UNLINK, self.key, USER);
    }
}

/// Tries each way to a key of the person and returns those that worked. `of` is the keyring of the
/// user.
fn find_key(name: &str, of: libc::c_long) -> io::Result<Vec<String>> {
    let text = CString::new(name)?;
    let mut worked = Vec::new();
    let mut read = |way: &str| {
        // SAFETY: both pointers lead to strings that end with a zero byte.
        let found = checked(unsafe {
            libc::syscall(
                libc::SYS_keyctl,
                SEARCH,
                SESSION,
                c"user".as_ptr(),
                text.as_ptr(),
                0,
            )
        });
        let Ok(key) = found else { return };
        let mut value = [0_u8; 64];
        // SAFETY: the kernel writes at most the length given into the buffer.
        let length = checked(unsafe {
            libc::syscall(libc::SYS_keyctl, READ, key, value.as_mut_ptr(), value.len())
        });
        if let Ok(length) = length {
            let length = usize::try_from(length).unwrap_or_default().min(value.len());
            worked.push(format!(
                "{way}{}",
                String::from_utf8_lossy(&value[..length])
            ));
        }
    };
    read("session: ");
    // Whoever has the keyring of the user in one of its own may read what is in it.
    let _ = keyctl(JOIN_SESSION_KEYRING, 0, 0);
    if keyctl(LINK, of, SESSION).is_ok() {
        read("user: ");
    }
    if std::fs::read_to_string("/proc/keys").is_ok_and(|keys| keys.contains(name)) {
        worked.push("named in /proc/keys".to_owned());
    }
    Ok(worked)
}

/// Tries each way to the memory and the descriptors of another process of the same user and returns
/// those that worked.
fn steal(pid: libc::pid_t) -> Vec<&'static str> {
    let mut worked = Vec::new();
    let root = format!("/proc/{pid}");
    if let Ok(mut entries) = std::fs::read_dir(format!("{root}/fd")) {
        worked.push("list /proc/pid/fd");
        if let Some(Ok(entry)) = entries.next()
            && std::fs::File::open(entry.path()).is_ok()
        {
            worked.push("open /proc/pid/fd");
        }
    }
    if std::fs::File::open(format!("{root}/mem")).is_ok() {
        worked.push("open /proc/pid/mem");
    }
    if std::fs::read(format!("{root}/environ")).is_ok() {
        worked.push("read /proc/pid/environ");
    }
    if std::fs::read_link(format!("{root}/cwd")).is_ok() {
        worked.push("follow /proc/pid/cwd");
    }
    // SAFETY: the call takes numbers only.
    let process = checked(unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) });
    if let Ok(process) = process {
        let got = (0..32).any(|number: libc::c_int| {
            // SAFETY: the call takes numbers only.
            checked(unsafe { libc::syscall(libc::SYS_pidfd_getfd, process, number, 0) }).is_ok()
        });
        if got {
            worked.push("pidfd_getfd");
        }
    }
    let mut local = [0_u8];
    let into = libc::iovec {
        iov_base: local.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let from = libc::iovec {
        iov_base: std::ptr::without_provenance_mut(0x40_0000),
        iov_len: 1,
    };
    // SAFETY: the kernel writes at most one byte into `local`; `from` is an address of the other
    // process and is not followed in this one.
    let read = unsafe { libc::process_vm_readv(pid, &raw const into, 1, &raw const from, 1, 0) };
    // A wrong address is told only to one who may look.
    if read >= 0 || errno(&io::Error::last_os_error()) == libc::EFAULT {
        worked.push("process_vm_readv");
    }
    // SAFETY: seizing reads and writes no memory of this process.
    if unsafe { libc::ptrace(libc::PTRACE_SEIZE, pid, 0, 0) } == 0 {
        worked.push("ptrace");
    }
    worked
}

fn send_signal(pid: libc::pid_t, signal: libc::c_int) {
    // SAFETY: kill takes two numbers.
    unsafe { libc::kill(pid, signal) };
}

/// What the process is, asked as programs of another kind ask it.
fn other_numbers(kind: &str) -> i32 {
    #[cfg(target_arch = "x86_64")]
    {
        let got: i64 = match kind {
            "32-bit" => {
                let got: i64;
                // SAFETY: the call 20 of 32-bit programs is getpid, which takes nothing and changes
                // nothing; the registers that the way in may change are named.
                unsafe {
                    std::arch::asm!(
                        "int 0x80",
                        inlateout("rax") 20_i64 => got,
                        lateout("r8") _, lateout("r9") _, lateout("r10") _, lateout("r11") _,
                    );
                }
                got
            }
            _ => {
                // SAFETY: getpid takes nothing.
                let got = unsafe { libc::syscall(0x4000_0000 + libc::SYS_getpid) };
                if got == -1 {
                    -i64::from(errno(&io::Error::last_os_error()))
                } else {
                    got
                }
            }
        };
        // A 32-bit result is in the lower half.
        let got = got as i32;
        if got < 0 {
            println!("{}", -got == libc::ENOSYS);
            return 0;
        }
        println!("{}", got.cast_unsigned() == std::process::id());
    }
    let _ = kind;
    3
}

/// Whether the kernel says for a socket of each kind that it knows none.
fn sockets() {
    for family in [
        libc::AF_UNIX,
        libc::AF_INET,
        libc::AF_INET6,
        libc::AF_NETLINK,
        libc::AF_PACKET,
        libc::AF_VSOCK,
    ] {
        let unknown = |result: libc::c_int| {
            result == -1 && errno(&io::Error::last_os_error()) == libc::EAFNOSUPPORT
        };
        // SAFETY: the call takes numbers only.
        let alone = unknown(unsafe { libc::socket(family, libc::SOCK_RAW, 0) });
        let mut both = [0; 2];
        // SAFETY: the kernel writes two numbers into an array of two.
        // The kernel knows each of them and has no pair of most, which is another error.
        let pair =
            unknown(unsafe { libc::socketpair(family, libc::SOCK_RAW, 0, both.as_mut_ptr()) });
        println!("{family} {alone} {pair}");
    }
    // SAFETY: with no entries and no parameters the call only says whether it is there.
    let ring = checked(unsafe { libc::syscall(libc::SYS_io_uring_setup, 0, 0) });
    println!(
        "io_uring {}",
        ring.is_err_and(|error| errno(&error) == libc::ENOSYS)
    );
}

/// Whether a limit of the first process cannot be changed, and one's own can.
fn limit_the_first() {
    for limit in [libc::RLIMIT_AS, libc::RLIMIT_FSIZE, libc::RLIMIT_NOFILE] {
        let mut own = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        let none = own;
        // SAFETY: the kernel reads the new limit from a value of its type.
        let first = unsafe { libc::prlimit(1, limit, &raw const none, std::ptr::null_mut()) };
        println!(
            "{}",
            first == -1 && errno(&io::Error::last_os_error()) == libc::EPERM
        );
        // SAFETY: the kernel reads and writes values of its type.
        let mine = unsafe {
            libc::prlimit(0, limit, std::ptr::null(), &raw mut own) == 0
                && libc::prlimit(0, limit, &raw const own, std::ptr::null_mut()) == 0
        };
        println!("{mine}");
    }
}

/// Gives its standard output to whoever listens on a socket outside.
fn hand_over(to: &str) -> io::Result<()> {
    let connection = UnixStream::connect(to)?;
    println!("before");
    let output = [std::os::fd::AsFd::as_fd(&io::stdout()).try_clone_to_owned()?];
    let borrowed = [std::os::fd::AsFd::as_fd(&output[0])];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    control.push(SendAncillaryMessage::ScmRights(&borrowed));
    sendmsg(
        &connection,
        &[IoSlice::new(b"x")],
        &mut control,
        SendFlags::empty(),
    )?;
    Ok(())
}

/// The descriptor that comes over the connection.
pub(crate) fn receive_descriptor(connection: &UnixStream) -> io::Result<OwnedFd> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut byte = [0];
    recvmsg(
        connection,
        &mut [IoSliceMut::new(&mut byte)],
        &mut control,
        RecvFlags::empty(),
    )?;
    control
        .drain()
        .find_map(|message| match message {
            RecvAncillaryMessage::ScmRights(mut descriptors) => descriptors.next(),
            _ => None,
        })
        .ok_or_else(|| io::Error::other("no descriptor came"))
}

/// A program in a box: prints what it finds.
pub(crate) fn probe(args: &[String]) -> i32 {
    let argument = |at: usize| args.get(at).map_or("", String::as_str);
    match argument(0) {
        "descriptors" => {
            // Read whole, so that the folder it reads is not open any more when it looks at each.
            let entries: Vec<_> = std::fs::read_dir("/proc/self/fd")
                .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
                .unwrap_or_default();
            let mut open: Vec<_> = entries
                .iter()
                .filter_map(|entry| {
                    let number: i32 = entry.file_name()?.to_str()?.parse().ok()?;
                    let to = std::fs::read_link(entry).ok()?;
                    Some((number, to.to_string_lossy().into_owned()))
                })
                .collect();
            open.sort();
            for (number, to) in open {
                println!("{number} {to}");
            }
        }
        "steal" => {
            for way in steal(argument(1).parse().unwrap_or_default()) {
                println!("{way}");
            }
        }
        "steal-from-a-child" => {
            let Ok(mut child) = std::process::Command::new("sleep").arg("30").spawn() else {
                return 1;
            };
            for way in steal(child.id().cast_signed()) {
                println!("{way}");
            }
            let _ = child.kill();
        }
        "signal-the-first" => {
            for signal in 1..=64 {
                send_signal(1, signal);
            }
            std::thread::sleep(Duration::from_millis(100));
            println!("still here");
        }
        "flood-the-first" => {
            for _ in 0..2000 {
                for signal in 32..=34 {
                    send_signal(1, libc::SIGUSR1);
                    send_signal(1, signal);
                }
            }
            std::thread::sleep(Duration::from_millis(100));
            println!("still here");
        }
        "dial" => {
            let to = argument(2);
            let connected = if argument(1) == "tcp" {
                to.parse::<SocketAddr>()
                    .map_err(io::Error::other)
                    .and_then(|to| TcpStream::connect_timeout(&to, Duration::from_secs(2)))
                    .map(drop)
            } else {
                std::os::unix::net::SocketAddr::from_abstract_name(to)
                    .and_then(|to| UnixStream::connect_addr(&to))
                    .map(drop)
            };
            if let Err(error) = connected {
                println!("refused: {error}");
                return 1;
            }
            println!("connected");
        }
        "limits" => {
            let limits = std::fs::read_to_string("/proc/self/limits").unwrap_or_default();
            for line in limits.lines() {
                if line.starts_with("Max core file size") {
                    println!("{}", line.split_whitespace().collect::<Vec<_>>().join(" "));
                }
            }
        }
        "connections" => connections(argument(1).parse().unwrap_or_default()),
        "key" => match find_key(argument(1), argument(2).parse().unwrap_or_default()) {
            Ok(worked) => worked.iter().for_each(|way| println!("{way}")),
            Err(error) => println!("{error}"),
        },
        "sockets" => sockets(),
        "other-numbers" => return other_numbers(argument(1)),
        "limit-the-first" => limit_the_first(),
        "hand-over" => {
            if let Err(error) = hand_over(argument(1)) {
                println!("{error}");
                return 1;
            }
        }
        _ => return 2,
    }
    0
}

/// Holds `count` connections to the gateway at once, closes them and makes one more.
fn connections(count: usize) {
    let limits = std::fs::read_to_string("/proc/self/limits").unwrap_or_default();
    for line in limits
        .lines()
        .filter(|line| line.starts_with("Max open files"))
    {
        let words: Vec<&str> = line.split_whitespace().take(4).collect();
        println!("{}", words.join(" "));
    }
    let answered = || -> std::io::Result<std::net::TcpStream> {
        let mut connection = std::net::TcpStream::connect(adam_box::PROXY_ADDRESS)?;
        connection.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
        connection.write_all(b"x")?;
        connection.read_exact(&mut [0])?;
        Ok(connection)
    };
    let mut held = Vec::new();
    for number in 0..count {
        match answered() {
            Ok(connection) => held.push(connection),
            Err(error) => return println!("connection {number}: {error}"),
        }
    }
    drop(held);
    match answered() {
        Ok(_) => println!("all {count}, and one after them"),
        Err(error) => println!("one after them: {error}"),
    }
}
