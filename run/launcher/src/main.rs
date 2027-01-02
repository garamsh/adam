//! `adam-launcher` starts the plugins of one body and the boxes of its commands. It is a person's way
//! in on a PC, and the program that is started first.

mod sys;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use adam_box::{Maker, Program, Tools, VERB};
use adam_launcher::{Cluster, Config, Secrets, Server, Service, program_of, waits};
use adam_sluice::Gateway;
use rustix::process::{DumpableBehavior, Resource, Rlimit};
use tokio::signal::unix::{SignalKind, signal};
use zeroize::Zeroizing;

const USAGE: &str = "\
adam-launcher --dir <folder> [flags]
  --dir <folder>               the body's folder
  --parent-fd <descriptor>     reading end of a pipe; the launcher ends when the writing end is closed
  --key <name=descriptor>      a brain's key or a secret, an open file that is read once
  --max-boxes <count>          how many commands run at the same time
  --max-output <bytes>         from how many bytes of kept output on no new command starts
  --keep-for <seconds>         how long the name and the output of a forgotten command are kept
  --bwrap <path>               bubblewrap, where it is in no folder of the system
  --systemd-run <path>         systemd-run, as --bwrap
  --busctl <path>              busctl, as --bwrap
  --wrappers <folder>          the launcher of a Pod: a folder for each plugin container";

/// The most bytes of a value that comes by --key.
const MAX_SECRET: usize = 64 << 10;
const MAX_BOXES: usize = 64;
const MAX_OUTPUT: u64 = 2 << 30;
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

struct Options {
    folder: PathBuf,
    parent: Option<RawFd>,
    secrets: Secrets,
    max_boxes: usize,
    max_output: u64,
    kept_for: Duration,
    tools: Tools,
    /// The folder of the wrappers, for the launcher of a Pod.
    wrappers: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args.first().is_some_and(|first| first == VERB) {
        let code = adam_box::supervise();
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("adam-launcher: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<OsString>) -> Result<(), String> {
    let mut came =
        sys::inherited().map_err(|error| format!("look at what it was started with: {error}"))?;
    keep_to_itself().map_err(|error| format!("keep its memory to itself: {error}"))?;
    let options = options(args, &mut came)?;
    let parent = match options.parent {
        None => None,
        Some(number) => Some(pipe(came.remove(&number))?),
    };
    // What came and was not named: held on to, the other end of a pipe would never look closed.
    drop(came);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(serve(options, parent))
}

/// Keeps the launcher's memory, its descriptors and what it writes from others.
fn keep_to_itself() -> io::Result<()> {
    rustix::process::umask(rustix::fs::Mode::RWXG | rustix::fs::Mode::RWXO);
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    Ok(rustix::process::setrlimit(Resource::Core, none)?)
}

fn options(args: Vec<OsString>, came: &mut BTreeMap<RawFd, OwnedFd>) -> Result<Options, String> {
    let mut folder = None;
    let mut options = Options {
        folder: PathBuf::new(),
        parent: None,
        secrets: Secrets::new(),
        max_boxes: MAX_BOXES,
        max_output: MAX_OUTPUT,
        kept_for: KEPT_FOR,
        tools: Tools {
            session: std::env::vars_os().collect(),
            ..Tools::default()
        },
        wrappers: None,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let wrong = || format!("{}: not a flag\n{USAGE}", arg.display());
        let text = arg.to_str().ok_or_else(wrong)?;
        let Some(flag) = text.strip_prefix("--").or_else(|| text.strip_prefix('-')) else {
            return Err(wrong());
        };
        let (flag, value) = match flag.split_once('=') {
            Some((flag, value)) => (flag, OsString::from(value)),
            None => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--{flag} has no value"))?;
                (flag, value)
            }
        };
        match flag {
            "wrappers" => options.wrappers = Some(value.into()),
            "dir" => folder = Some(PathBuf::from(value)),
            "parent-fd" => options.parent = Some(number(flag, &value)?),
            "key" => key(&value, came, &mut options.secrets)?,
            "max-boxes" => options.max_boxes = count(flag, &value)?,
            "max-output" => options.max_output = count(flag, &value)?,
            "keep-for" => options.kept_for = Duration::from_secs(count(flag, &value)?),
            "bwrap" => options.tools.bubblewrap = Some(value.into()),
            "systemd-run" => options.tools.systemd_run = Some(value.into()),
            "busctl" => options.tools.busctl = Some(value.into()),
            _ => return Err(wrong()),
        }
    }
    let folder = folder.ok_or_else(|| format!("--dir has to be there\n{USAGE}"))?;
    if options.wrappers.is_some() && !options.secrets.is_empty() {
        return Err("with --wrappers the keys go to the wrappers, and not to the launcher".into());
    }
    // A mistyped folder makes no body.
    options.folder = std::path::absolute(folder).map_err(|error| error.to_string())?;
    Ok(options)
}

fn number<T: std::str::FromStr>(flag: &str, value: &OsString) -> Result<T, String> {
    let parsed = value.to_str().and_then(|value| value.parse().ok());
    parsed.ok_or_else(|| format!("--{flag} takes a number"))
}

/// A number that is 1 or more.
fn count<T: std::str::FromStr + Default + PartialOrd>(
    flag: &str,
    value: &OsString,
) -> Result<T, String> {
    let count: T = number(flag, value)?;
    if count > T::default() {
        Ok(count)
    } else {
        Err(format!("--{flag} is 1 or more"))
    }
}

/// Reads one value and closes its file, so that nothing the launcher starts can.
fn key(
    value: &OsString,
    came: &mut BTreeMap<RawFd, OwnedFd>,
    secrets: &mut Secrets,
) -> Result<(), String> {
    let wrong = || "--key takes name=descriptor, with a descriptor from 3 on".to_owned();
    let (name, number) = value
        .to_str()
        .and_then(|v| v.split_once('='))
        .ok_or_else(wrong)?;
    let number: RawFd = number.parse().map_err(|_| wrong())?;
    if name.is_empty() {
        return Err(wrong());
    }
    if secrets.contains_key(name) {
        return Err(format!("{name} is there twice"));
    }
    let file = came
        .remove(&number)
        .ok_or_else(|| format!("--key {name}: no file came at {number}"))?;
    // Room for all of it from the start, so that no copy is left behind as it grows.
    let mut value = Zeroizing::new(Vec::with_capacity(MAX_SECRET + 1));
    File::from(file)
        .take(MAX_SECRET as u64 + 1)
        .read_to_end(&mut value)
        .map_err(|error| format!("--key {name}: {error}"))?;
    // A file that an editor or a shell wrote ends with a newline, which is no part of the value.
    if value.last() == Some(&b'\n') {
        value.pop();
    }
    if value.last() == Some(&b'\r') {
        value.pop();
    }
    let bytes = value.len();
    if bytes == 0 || bytes > MAX_SECRET {
        return Err(format!(
            "the value of {name} has {bytes} bytes, not 1 to {MAX_SECRET}"
        ));
    }
    secrets.insert(name.to_owned(), value);
    Ok(())
}

/// The pipe whose end says that the parent is gone.
fn pipe(came: Option<OwnedFd>) -> Result<File, String> {
    let file = File::from(came.ok_or("--parent-fd: no file came at this number")?);
    let found = file
        .metadata()
        .map_err(|error| format!("--parent-fd: {error}"))?;
    if !found.file_type().is_fifo() {
        return Err("--parent-fd is not a pipe".to_owned());
    }
    Ok(file)
}

/// This program, what it starts outside a box, and that of who started it. The text says which of
/// them is not known.
fn own_programs(
    maker: &Maker,
    gateway: Option<&Path>,
    parent: bool,
) -> (Vec<Program>, Option<String>) {
    let mut programs = vec![Program {
        of: "what the launcher starts itself".to_owned(),
        names: maker.programs().to_vec(),
    }];
    programs.extend(gateway.map(|path| Program {
        of: "the gateway".to_owned(),
        names: vec![path.to_owned()],
    }));
    let parent = parent
        .then(rustix::process::getppid)
        .flatten()
        .and_then(|pid| u32::try_from(pid.as_raw_nonzero().get()).ok())
        .map(|pid| ("the command line", pid));
    let mut unknown = Vec::new();
    for (who, pid) in std::iter::once(("the launcher", std::process::id())).chain(parent) {
        match program_of(who, pid) {
            Ok(program) => programs.push(program),
            Err(error) => {
                unknown.push(error.to_string());
                programs.extend(error.found);
            }
        }
    }
    let unknown = (!unknown.is_empty()).then(|| unknown.join("; "));
    (programs, unknown)
}

/// The body's sluice when it came with this program, `None` when it did not.
fn find_gateway(folder: &Path) -> Result<Option<(PathBuf, Rc<Gateway>)>, String> {
    let own = std::env::current_exe().map_err(|error| error.to_string())?;
    let program = match adam_sluice::find(&own) {
        Ok(program) => program,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            eprintln!("no sluice lies beside this program, so no box that names a host starts");
            return Ok(None);
        }
        Err(error) => return Err(error.to_string()),
    };
    let gateway = Gateway::new(adam_sluice::Config {
        program: program.clone(),
        folder: folder.join("sluice"),
        every: None,
    })
    .map_err(|error| error.to_string())?;
    Ok(Some((program, Rc::new(gateway))))
}

async fn serve(options: Options, parent: Option<File>) -> Result<(), String> {
    let stopped = stop_signals(parent).map_err(|error| error.to_string())?;
    // It is not made here, and a mistyped one stays so.
    fs::metadata(&options.folder).map_err(|error| format!("--dir: {error}"))?;
    if let Some(wrappers) = &options.wrappers {
        let (cluster, events) = Cluster::open(wrappers)
            .await
            .map_err(|error| error.to_string())?;
        let server = Server::listen_cluster(&options.folder).map_err(|error| error.to_string())?;
        // What runs goes on, and the next launcher takes it up.
        server.serve_cluster(cluster, events, stopped).await;
        return Ok(());
    }
    let maker = Maker::new(options.tools).map_err(|error| error.to_string())?;
    if let Some(why) = maker.no_groups() {
        eprintln!("boxes have no control group: {why}");
    }
    let gateway = find_gateway(&options.folder)?;
    let (outside, unknown) = own_programs(
        &maker,
        gateway.as_ref().map(|(program, _)| program.as_path()),
        options.parent.is_some(),
    );
    let gateway = gateway.map(|(_, gateway)| gateway);
    let (sender, happened) = tokio::sync::mpsc::unbounded_channel();
    let config = Config {
        folder: options.folder.clone(),
        maker,
        gateway: gateway.clone(),
        secrets: options.secrets,
        outside,
        unknown,
        max_boxes: options.max_boxes,
        max_output: options.max_output,
        kept_for: options.kept_for,
        core_back_within: waits::CORE_BACK_WITHIN,
    };
    let service = Service::open(config, sender)
        .await
        .map_err(|error| error.to_string())?;
    let server = Server::listen(&options.folder).map_err(|error| error.to_string())?;
    let mut report = |event| eprintln!("sluice: {event:?}");
    let service = {
        let serving = server.serve(service, happened, stopped);
        tokio::pin!(serving);
        match &gateway {
            None => serving.await,
            Some(gateway) => tokio::select! {
                service = &mut serving => service,
                () = gateway.watch(std::future::pending(), &mut report) => serving.await,
            },
        }
    };
    // What runs goes on, and the next launcher takes it up.
    service.close().await.map_err(|error| error.to_string())
}

/// Done when a signal asks the launcher to end, or its parent is gone.
fn stop_signals(parent: Option<File>) -> io::Result<impl Future<Output = ()>> {
    let mut interrupted = signal(SignalKind::interrupt())?;
    let mut terminated = signal(SignalKind::terminate())?;
    let mut hung_up = signal(SignalKind::hangup())?;
    let (gone, alone) = tokio::sync::oneshot::channel::<()>();
    let watched = parent.is_some();
    if let Some(mut parent) = parent {
        std::thread::Builder::new()
            .name("parent".to_owned())
            .spawn(move || {
                // A parent that cannot be watched any more counts as gone too.
                let _ = io::copy(&mut parent, &mut io::sink());
                // Nobody listens once the launcher ends for another reason.
                let _ = gone.send(());
            })?;
    }
    Ok(async move {
        let alone = async {
            if watched {
                let _ = alone.await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = interrupted.recv() => {}
            _ = terminated.recv() => {}
            _ = hung_up.recv() => {}
            () = alone => {}
        }
    })
}
