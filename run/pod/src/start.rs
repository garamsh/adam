//! A start of the plugin: what it is refused for, and the program that becomes it.

use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::fd::{AsFd as _, AsRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use adam_box::{RUN_FOLDER, end_all, own_session};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_launcher::{
    MAX_KEY, box_environment, box_needs_ca, is_plugin_name, key_pipe, start_information,
};
use nix::spawn::{PosixSpawnFileActions, posix_spawn};
use nix::sys::signal::{Signal, kill};
use nix::sys::wait::waitpid;
use nix::unistd::Pid;
use rustix::fs::{Access, access};
use rustix::process::{Resource, Rlimit};
use sha2::{Digest as _, Sha256};

use crate::Config;
use crate::enter::{Order, READABLE, TEMPORARY, VERB};
use crate::mounts;

/// The places at, over and below which a spec puts no folder.
const TAKEN: [&str; 4] = ["/proc", "/sys", "/dev", TEMPORARY];

/// The places at which kubelets and runtimes mount something of their own, whatever the Pod says.
/// They were seen with containerd, CRI-O and Docker, with a user namespace for the Pod and without
/// one. What is mounted in /proc and /sys differs too much between runtimes and nodes to be named.
const ALWAYS: [&str; 20] = [
    "/dev",
    "/dev/console",
    "/dev/full",
    "/dev/mqueue",
    "/dev/null",
    "/dev/pts",
    "/dev/random",
    "/dev/shm",
    "/dev/termination-log",
    "/dev/tty",
    "/dev/urandom",
    "/dev/zero",
    "/etc/group",
    "/etc/hostname",
    "/etc/hosts",
    "/etc/passwd",
    "/etc/resolv.conf",
    "/run/.containerenv",
    // An image may have /var/run as a link to /run.
    "/run/secrets/kubernetes.io/serviceaccount",
    "/var/run/secrets/kubernetes.io/serviceaccount",
];

fn utf8(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{} is not UTF-8", path.display()))
}

/// Whether the path is absolute and says each of its steps once.
pub(crate) fn clean(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|rest| {
        rest.is_empty() || rest.split('/').all(|step| !["", ".", ".."].contains(&step))
    })
}

/// Starts the plugin and returns its process, once it runs. `open_files` is the limit on open files
/// that it gets.
pub(crate) fn start(
    config: &Config,
    start: &wire::StartPlugin,
    sockets: &[OwnedFd],
    open_files: Rlimit,
) -> Result<Pid, String> {
    let none = core::Box::default();
    let b = start.r#box.as_ref().unwrap_or(&none);
    let program = start.program.clone().unwrap_or_default();
    if start.command_box.is_some() {
        return Err("a cluster has no boxes of commands: a computer runs them".to_owned());
    }
    match (b.hosts.is_empty(), &config.gateway) {
        (false, None) => {
            return Err(
                "its box names hosts, and the wrapper was told of no gateway (--gateway)"
                    .to_owned(),
            );
        }
        (true, Some(_)) => {
            return Err("its box names no host, and its container has a gateway".to_owned());
        }
        _ => {}
    }
    if box_needs_ca(b) && config.ca.is_none() {
        return Err("its box has a secret, and the wrapper was told of no CA (--ca)".to_owned());
    }
    if !start.key.is_empty() && !b.secrets.is_empty() {
        return Err("a brain's box has no secret but the key of its model's API".to_owned());
    }
    check_program(&program)?;
    let ca = config
        .ca
        .as_deref()
        .map(utf8)
        .transpose()?
        .unwrap_or_default();
    let (readable, writable) = folders(config, &program.path, &b.folders)?;
    let order = Order {
        environment: box_environment(b, &ca),
        program: program.path,
        arguments: program.arguments,
        readable,
        writable,
        ca,
    };
    let socket_folder = config.socket.parent().unwrap_or(&config.socket);
    mounts::read_only(socket_folder, &[])
        .map_err(|why| format!("the folder of the launcher's socket: {why}"))?;
    named_sockets(&b.sockets)?;
    let key = key(config, &start.key)?;
    only_known(config, &order)?;
    empty(Path::new(TEMPORARY))?;
    // The plugin finds the socket of its gateway where this container has it.
    let gateway = config.gateway.as_deref().filter(|_| !b.hosts.is_empty());
    let gateway = gateway.map(utf8).transpose()?;
    let information = start_information(start, gateway.as_deref())
        .map_err(|error| format!("make the start information: {error}"))?;
    spawn(config, &order, sockets, information, &key, open_files)
}

fn check_program(program: &core::Program) -> Result<(), String> {
    if !clean(&program.path) {
        return Err(format!(
            "{:?} is not a clean absolute path of a program",
            program.path
        ));
    }
    if program.digest.is_empty() {
        // The image is named by its own.
        return Ok(());
    }
    let failed = |error: io::Error| format!("the program: {error}");
    let mut file = File::open(&program.path).map_err(failed)?;
    let mut hash = Sha256::new();
    let mut some = vec![0; 64 << 10];
    loop {
        let count = file.read(&mut some).map_err(failed)?;
        if count == 0 {
            break;
        }
        hash.update(some.get(..count).unwrap_or_default());
    }
    if hash.finalize().as_slice() != program.digest {
        return Err(format!(
            "{} has another digest than the one it is to be started by",
            program.path
        ));
    }
    Ok(())
}

/// The folders of the spec that the plugin may read and those that it may write, which whoever made
/// the Pod mounted there.
fn folders(
    config: &Config,
    program: &str,
    folders: &[core::Folder],
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut kept: Vec<PathBuf> = config.keys.values().cloned().collect();
    kept.extend(config.socket.parent().map(Path::to_owned));
    // A cluster mounts a secret as links to where its present version is.
    let real = kept
        .iter()
        .map(fs::canonicalize)
        .collect::<io::Result<Vec<_>>>()
        .map_err(|error| format!("what the plugin may not have: {error}"))?;
    kept.extend(real);
    for path in &kept {
        let mut open = [TEMPORARY, program].into_iter().chain(READABLE);
        if let Some(folder) = open.find(|folder| path.starts_with(folder)) {
            return Err(format!(
                "{} is in {folder}, which every plugin may read",
                path.display()
            ));
        }
    }
    let (mut readable, mut writable) = (Vec::new(), Vec::new());
    for folder in folders {
        let target = &folder.target;
        if !clean(target) {
            return Err(format!(
                "{target:?} is not a clean absolute path of a folder"
            ));
        }
        let path = Path::new(target);
        let real =
            fs::canonicalize(path).map_err(|error| format!("a folder for the box: {error}"))?;
        if real != path {
            return Err(format!(
                "{target} leads to {}, and a folder is mounted at its own place",
                real.display()
            ));
        }
        for other in TAKEN.into_iter().chain(READABLE) {
            if path.starts_with(other) || Path::new(other).starts_with(path) {
                return Err(format!(
                    "nothing can be put at {target}, since the box has something else at {other}"
                ));
            }
        }
        if kept.iter().any(|kept| kept.starts_with(path)) {
            return Err(format!(
                "the folder {target} holds what the plugin may not have"
            ));
        }
        if folder.writable && Path::new(program).starts_with(path) {
            return Err(format!(
                "the plugin could change its own program in {target}"
            ));
        }
        if folder.writable {
            writable.push(target.clone());
        } else {
            readable.push(target.clone());
        }
    }
    let but: Vec<PathBuf> = writable.iter().map(PathBuf::from).collect();
    for folder in &readable {
        mounts::read_only(Path::new(folder), &but)?;
    }
    Ok((readable, writable))
}

/// Where a box has the sockets that its spec names.
fn sockets_folder() -> PathBuf {
    Path::new(RUN_FOLDER).join("sockets")
}

/// Fails unless the sockets that the box names are there, and no other.
fn named_sockets(sockets: &[core::LocalSocket]) -> Result<(), String> {
    for socket in sockets {
        if !is_plugin_name(&socket.name) {
            return Err(format!("{:?} does not name a socket", socket.name));
        }
        let path = sockets_folder().join(&socket.name);
        let is = fs::metadata(&path).map_err(|error| format!("a socket for the box: {error}"))?;
        if !is.file_type().is_socket() {
            return Err(format!("{} is not a socket", path.display()));
        }
    }
    only_sockets(&sockets_folder(), &sockets_folder(), sockets)
}

/// Fails when a folder holds another socket than those named. Other files are no way out, and the
/// node's side may keep some there.
fn only_sockets(root: &Path, folder: &Path, named: &[core::LocalSocket]) -> Result<(), String> {
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    let failed = |error: io::Error| format!("look at {}: {error}", folder.display());
    let entries = match fs::read_dir(folder) {
        Err(error) if gone(&error) => return Ok(()),
        entries => entries.map_err(failed)?,
    };
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let path = entry.path();
        if entry.file_type().map_err(failed)?.is_dir() {
            only_sockets(root, &path, named)?;
            continue;
        }
        // A link leads to a socket as well as the socket itself.
        let is = match fs::metadata(&path) {
            Err(error) if gone(&error) => continue,
            is => is.map_err(failed)?,
        };
        let name = path.strip_prefix(root).unwrap_or(&path);
        if is.file_type().is_socket() && !named.iter().any(|s| name == Path::new(&s.name)) {
            return Err(format!(
                "its box does not name the socket {}, which its container has in {}",
                name.display(),
                root.display()
            ));
        }
    }
    Ok(())
}

/// Fails when the container has a mount that is not the runtime's own and that neither the spec nor
/// the wrapper's settings lead to. Through a socket in it the plugin could reach what its spec does
/// not give it.
fn only_known(config: &Config, order: &Order) -> Result<(), String> {
    // A volume may bring this program into the image of a plugin.
    let own = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut files = vec![own.as_path(), Path::new(&order.program), &config.socket];
    files.extend(config.gateway.as_deref());
    files.extend(config.ca.as_deref());
    files.extend(config.keys.values().map(PathBuf::as_path));
    let sockets = sockets_folder();
    let mut folders = vec![Path::new("/proc"), Path::new("/sys"), &sockets];
    folders.extend(order.readable.iter().chain(&order.writable).map(Path::new));
    let places = mounts::below(Path::new("/")).map_err(|error| error.to_string())?;
    let unknown: Vec<String> = places
        .iter()
        .filter(|place| {
            !(place.as_path() == Path::new(TEMPORARY)
                || ALWAYS
                    .iter()
                    .any(|always| place.as_path() == Path::new(always))
                || config.image.contains(place)
                || files.iter().any(|file| file.starts_with(place))
                || folders.iter().any(|folder| place.starts_with(folder)))
        })
        .map(|place| place.display().to_string())
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "the container has mounts that its spec does not name and the wrapper was not told of: {}",
            unknown.join(", ")
        ));
    }
    Ok(())
}

/// The key of that name, which the plugin itself cannot open. Empty for no name.
fn key(config: &Config, name: &str) -> Result<Vec<u8>, String> {
    if name.is_empty() {
        return Ok(Vec::new());
    }
    let path = config
        .keys
        .get(name)
        .ok_or_else(|| format!("the wrapper was not given the key {name}"))?;
    let mut value = fs::read(path).map_err(|error| format!("the key {name}: {error}"))?;
    for end in *b"\n\r" {
        if value.last() == Some(&end) {
            value.pop();
        }
    }
    if value.is_empty() || value.len() > MAX_KEY {
        let bytes = value.len();
        return Err(format!(
            "the key {name} has {bytes} bytes, not 1 to {MAX_KEY}"
        ));
    }
    Ok(value)
}

/// Removes all that is in a folder, which has to be one to write in. It removes nothing when
/// something is mounted in it, since that belongs to whoever made the Pod.
fn empty(folder: &Path) -> Result<(), String> {
    let name = folder.display();
    access(folder, Access::WRITE_OK)
        .map_err(|error| format!("the container has no {name} to write in: {error}"))?;
    let places = mounts::below(folder).map_err(|error| error.to_string())?;
    if let Some(place) = places.first() {
        return Err(format!(
            "{name} is emptied before each start, and the container has a mount in it at {}",
            place.display()
        ));
    }
    let failed = |error: io::Error| format!("empty {name}: {error}");
    for entry in fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let path = entry.path();
        let folder = entry.file_type().map_err(failed)?.is_dir();
        let removed = if folder {
            fs::remove_dir_all(&path).or_else(|_| {
                open_up(&path)?;
                fs::remove_dir_all(&path)
            })
        } else {
            fs::remove_file(&path)
        };
        removed.map_err(failed)?;
    }
    Ok(())
}

/// Gives the owner the right to write in a folder and in all in it: one without that right keeps
/// what is in it. No link is followed.
fn open_up(folder: &Path) -> io::Result<()> {
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            open_up(&entry.path())?;
        }
    }
    Ok(())
}

/// Starts this program again as [`VERB`], which becomes the plugin, and returns when it did.
fn spawn(
    config: &Config,
    order: &Order,
    sockets: &[OwnedFd],
    information: OwnedFd,
    key: &[u8],
    open_files: Rlimit,
) -> Result<Pid, String> {
    let failed = |error: io::Error| format!("start the plugin: {error}");
    let null = File::open("/dev/null").map_err(failed)?;
    let key = key_pipe(key).map_err(failed)?;
    let content = serde_json::to_vec(order).map_err(|error| failed(error.into()))?;
    let told = adam_box::memory(&content).map_err(failed)?;
    let (mut reason, to) = io::pipe().map_err(failed)?;
    let (out, errors) = (io::stdout(), io::stderr());
    let mut files = vec![null.as_fd(), out.as_fd(), errors.as_fd()];
    files.extend(sockets.iter().map(|socket| socket.as_fd()));
    files.extend([information.as_fd(), key.as_fd(), told.as_fd(), to.as_fd()]);
    let text = |bytes: &[u8]| CString::new(bytes).map_err(io::Error::other);
    let path = text(config.program.as_os_str().as_bytes()).map_err(failed)?;
    let words = [c"adam-wrapper", &text(VERB.as_bytes()).map_err(failed)?];
    let child = launch(&path, &words, &files, open_files).map_err(failed)?;
    drop(to);
    // It is closed when the plugin runs, and says why when it does not.
    let mut said = String::new();
    let why = match reason.read_to_string(&mut said) {
        Ok(0) => return Ok(child),
        Ok(_) => said,
        Err(error) => error.to_string(),
    };
    // It may have ended already.
    let _ = kill(child, Signal::SIGKILL);
    waitpid(child, None).map_err(|error| format!("{why}; and wait for it: {error}"))?;
    end_all().map_err(|error| format!("{why}; and end it: {error}"))?;
    Err(why)
}

/// Starts a program in a session of its own with `files` as its first descriptors and no variable.
fn launch(
    path: &CStr,
    words: &[&CStr],
    files: &[std::os::fd::BorrowedFd<'_>],
    open_files: Rlimit,
) -> io::Result<Pid> {
    // Duplicates above all the numbers that they go to, so that none is lost under another.
    let above = RawFd::try_from(files.len()).map_err(io::Error::other)?;
    let duplicates = files
        .iter()
        .map(|file| rustix::io::fcntl_dupfd_cloexec(file, above))
        .collect::<Result<Vec<_>, _>>()?;
    let mut actions = PosixSpawnFileActions::init()?;
    for (number, file) in (0..).zip(&duplicates) {
        actions.add_dup2(file.as_raw_fd(), number)?;
    }
    let session = own_session()?;
    // A program starts with the limits of the one that starts it. The files that are open already
    // stay open under a lower one.
    let raised = rustix::process::getrlimit(Resource::Nofile);
    rustix::process::setrlimit(Resource::Nofile, open_files)?;
    let none: [&CStr; 0] = [];
    let started = posix_spawn(path, &actions, &session, words, &none);
    rustix::process::setrlimit(Resource::Nofile, raised)?;
    Ok(started?)
}
