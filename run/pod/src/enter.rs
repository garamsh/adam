//! The program that becomes the plugin: it puts up the walls of one thread, and that thread starts
//! the plugin.

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::Command;

use landlock::{
    ABI, Access as _, AccessFs, BitFlags, CompatLevel, Compatible as _, PathBeneath, PathFd,
    Ruleset, RulesetAttr as _, RulesetCreatedAttr as _, RulesetStatus, Scope,
};
use rustix::process::{Resource, Rlimit};
use rustix::thread::{CapabilitySet, CapabilitySets};
use serde::{Deserialize, Serialize};

use crate::sys;

/// The first argument of the program that becomes the plugin.
pub const VERB: &str = "enter";

/// Behind the descriptors of the plugin, which are 0 to 6.
pub(crate) const ORDER_FD: i32 = 7;
/// Closed when the plugin runs, and told why when it does not.
pub(crate) const REASON_FD: i32 = 8;

/// The folder that is empty at each start.
pub(crate) const TEMPORARY: &str = "/tmp";

/// The folders of the image that every plugin may read and start programs from.
pub(crate) const READABLE: [&str; 8] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/etc",
];

const DEVICES: [&str; 5] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
];

/// The version of Landlock, that of Linux 6.12, that keeps abstract Unix sockets and signals in.
const SCOPED: ABI = ABI::V6;

/// What to start and what it may have.
#[derive(Serialize, Deserialize)]
pub(crate) struct Order {
    pub(crate) program: String,
    pub(crate) arguments: Vec<String>,
    pub(crate) environment: Vec<String>,
    /// The folders of the spec.
    pub(crate) readable: Vec<String>,
    pub(crate) writable: Vec<String>,
    /// Empty where the container has none.
    pub(crate) ca: String,
}

/// Becomes the plugin. It returns only when that failed, with the exit status.
#[must_use]
pub fn enter() -> i32 {
    // Kept from the start: the walls must not stand between this and the wrapper.
    let reason = sys::take_inherited(REASON_FD).map(File::from);
    let error = match become_the_plugin() {
        Ok(never) => match never {},
        Err(error) => error,
    };
    if let Ok(mut reason) = reason {
        // The wrapper that does not get it takes the plugin to run, and sees it end at once.
        let _ = reason.write_all(error.as_bytes());
    }
    1
}

enum Never {}

fn become_the_plugin() -> Result<Never, String> {
    let told = |what: &'static str| move |error: io::Error| format!("{what}: {error}");
    sys::close_on_exec_from(ORDER_FD.unsigned_abs())
        .map_err(told("close what the plugin may not have"))?;
    let mut order = Vec::new();
    sys::take_inherited(ORDER_FD)
        .map(File::from)
        .and_then(|mut file| file.read_to_end(&mut order))
        .map_err(told("read the order"))?;
    let order: Order =
        serde_json::from_slice(&order).map_err(|error| format!("read the order: {error}"))?;
    rustix::thread::set_no_new_privs(true)
        .map_err(|error| format!("give up new rights: {error}"))?;
    let none = CapabilitySets {
        effective: CapabilitySet::empty(),
        permitted: CapabilitySet::empty(),
        inheritable: CapabilitySet::empty(),
    };
    rustix::thread::set_capabilities(None, none)
        .map_err(|error| format!("give up all rights: {error}"))?;
    limit_tasks().map_err(told("limit the plugin's processes"))?;
    std::env::set_current_dir(TEMPORARY).map_err(told("go to /tmp"))?;
    keep_in(&order)?;
    filter_calls().map_err(told("filter the plugin's system calls"))?;
    let variables = order
        .environment
        .iter()
        .filter_map(|entry| entry.split_once('='));
    let error = Command::new(&order.program)
        .args(&order.arguments)
        .env_clear()
        .envs(variables)
        .exec();
    Err(format!("start {}: {error}", order.program))
}

/// Gives the plugin [`adam_box::MAX_TASKS`] processes and threads at most where they are counted for
/// its Pod. Elsewhere a limit would count what other Pods run too, and one of them could leave the
/// plugin no process.
fn limit_tasks() -> io::Result<()> {
    if !own_users()? {
        return Ok(());
    }
    // Nobody raises it again without a right that the plugin does not have, and neither does this.
    let now = rustix::process::getrlimit(Resource::Nproc);
    let most = u64::from(adam_box::MAX_TASKS).min(now.maximum.unwrap_or(u64::MAX));
    let limit = Rlimit {
        current: Some(most),
        maximum: Some(most),
    };
    Ok(rustix::process::setrlimit(Resource::Nproc, limit)?)
}

/// Whether the container has a user namespace other than the node's first. The kernel counts the
/// processes of a user in each namespace by itself.
pub(crate) fn own_users() -> io::Result<bool> {
    Ok(!all_users(&fs::read_to_string("/proc/self/uid_map")?))
}

/// Whether a map of users is that of the first namespace, in which every user is itself.
fn all_users(users: &str) -> bool {
    users.split_whitespace().eq(["0", "0", "4294967295"])
}

/// Leaves this thread the files that a plugin gets, and no process or abstract socket but its own
/// and those of its children. What it does not name is closed, such as /dev/shm, which all
/// containers of a Pod share.
fn keep_in(order: &Order) -> Result<(), String> {
    let cannot = |error: &dyn std::fmt::Display| {
        format!(
            "the node cannot keep plugins apart: that needs Linux 6.12 or later with Landlock on: {error}"
        )
    };
    let read = AccessFs::ReadFile | AccessFs::ReadDir;
    let execute = read | AccessFs::Execute;
    let device = AccessFs::ReadFile | AccessFs::WriteFile | AccessFs::Truncate;
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(SCOPED))
        .and_then(|set| set.scope(Scope::AbstractUnixSocket | Scope::Signal))
        .and_then(Ruleset::create)
        .map_err(|error| cannot(&error))?;
    // All but making devices, which nobody here may.
    let all = AccessFs::from_all(SCOPED) & !(AccessFs::MakeChar | AccessFs::MakeBlock);
    let mut allow = |path: &str, access: BitFlags<AccessFs>| {
        let refused =
            |error: &dyn std::fmt::Display| format!("let the plugin have {path}: {error}");
        let file = PathFd::new(path).map_err(|error| refused(&error))?;
        (&mut rules)
            .add_rule(PathBeneath::new(file, access))
            .map(|_| ())
            .map_err(|error| refused(&error))
    };
    // Not every image has each.
    for path in READABLE.iter().filter(|path| fs::metadata(path).is_ok()) {
        allow(path, execute)?;
    }
    for path in DEVICES {
        allow(path, device)?;
    }
    allow("/proc", read)?;
    allow(TEMPORARY, all)?;
    allow(&order.program, AccessFs::ReadFile | AccessFs::Execute)?;
    if !order.ca.is_empty() {
        allow(&order.ca, AccessFs::ReadFile.into())?;
    }
    for path in &order.readable {
        allow(path, execute)?;
    }
    for path in &order.writable {
        allow(path, all)?;
    }
    let status = rules.restrict_self().map_err(|error| cannot(&error))?;
    if status.ruleset != RulesetStatus::FullyEnforced {
        return Err(cannot(&"not all of the walls stand"));
    }
    Ok(())
}

/// The calls for memory, queues and semaphores that all containers of a Pod share, and those for
/// new namespaces, in which a plugin would have rights over more of the kernel. clone3 is one, since
/// its flags are where no filter can look. Programs then use clone.
const CLOSED: [libc::c_long; 17] = [
    libc::SYS_shmget,
    libc::SYS_shmat,
    libc::SYS_shmctl,
    libc::SYS_shmdt,
    libc::SYS_msgget,
    libc::SYS_msgsnd,
    libc::SYS_msgrcv,
    libc::SYS_msgctl,
    libc::SYS_semget,
    libc::SYS_semop,
    libc::SYS_semctl,
    libc::SYS_semtimedop,
    libc::SYS_mq_open,
    libc::SYS_mq_unlink,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_clone3,
];

/// Refuses a clone into a new namespace. The other filter has looked at the architecture.
fn no_namespace() -> [libc::sock_filter; 6] {
    let step = |code: u32, jf: u8, k: u32| libc::sock_filter {
        // Every code fits in its 16 bits.
        code: u16::try_from(code).unwrap_or(u16::MAX),
        jt: 0,
        jf,
        k,
    };
    let load = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
    let decide = libc::BPF_RET | libc::BPF_K;
    let namespaces = libc::CLONE_NEWUSER
        | libc::CLONE_NEWNS
        | libc::CLONE_NEWNET
        | libc::CLONE_NEWPID
        | libc::CLONE_NEWIPC
        | libc::CLONE_NEWUTS
        | libc::CLONE_NEWCGROUP;
    let clone = u32::try_from(libc::SYS_clone).unwrap_or(u32::MAX);
    [
        step(load, 0, 0),
        step(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, 3, clone),
        // The lower half of the first argument, which holds the flags.
        step(load, 0, 16),
        step(
            libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K,
            1,
            namespaces.cast_unsigned(),
        ),
        step(
            decide,
            0,
            libc::SECCOMP_RET_ERRNO | libc::EPERM.cast_unsigned(),
        ),
        step(decide, 0, libc::SECCOMP_RET_ALLOW),
    ]
}

/// Leaves this thread Unix sockets only, since all containers of a Pod share its network, and no new
/// namespaces, whatever the runtime of the node refuses.
fn filter_calls() -> io::Result<()> {
    let closed: Vec<u32> = CLOSED
        .iter()
        .map(|&number| u32::try_from(number).unwrap_or(u32::MAX))
        .collect();
    let calls = adam_box::filter(&[libc::AF_UNIX.cast_unsigned()], &closed)
        .ok_or_else(|| io::Error::other("no plugin is kept in on this architecture"))?;
    let calls: Vec<libc::sock_filter> = calls
        .as_chunks::<8>()
        .0
        .iter()
        .map(|&[a, b, jt, jf, c, d, e, f]| libc::sock_filter {
            code: u16::from_ne_bytes([a, b]),
            jt,
            jf,
            k: u32::from_ne_bytes([c, d, e, f]),
        })
        .collect();
    sys::filter_calls(&calls)?;
    sys::filter_calls(&no_namespace())
}

#[cfg(test)]
mod tests {
    use super::{ABI, SCOPED, all_users};

    /// Older kernels leave abstract sockets and signals open.
    #[test]
    fn no_landlock_before_that_of_linux_6_12_is_taken() {
        assert_eq!(SCOPED, ABI::V6);
    }

    #[test]
    fn all_users_are_those_of_the_first_namespace_alone() {
        assert!(all_users("         0          0 4294967295\n"));
        // A Pod with hostUsers: false, and a container of these tests.
        assert!(!all_users("         0     131072      65536\n"));
        assert!(!all_users("      1001       1001          1\n"));
        assert!(!all_users(
            "         0          0          1\n         1     100000      65536\n"
        ));
    }
}
