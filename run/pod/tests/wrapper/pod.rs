//! The container and the launcher of its Pod.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufReader, IoSlice, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_contract::start::v1alpha1::{Endpoint, Start};

use crate::probe::{READ, WORK};
use prost::Message as _;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

use crate::core::{PATIENCE, Said};

const PROGRAM: &str = "/program";
const LAUNCHER_AT: &str = "/run/adam/launcher";
const KEY: &str = "/run/adam/keys/model";
const CA: &str = "/run/adam/ca/ca.pem";
const GATEWAY: &str = "/run/adam/gateway/gateway.sock";

/// The folders of this machine that stand for an image.
fn image() -> Vec<&'static str> {
    ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc"]
        .into_iter()
        .filter(|path| fs::metadata(path).is_ok())
        .collect()
}

/// `adam-wrapper`, with what only a test sets.
pub fn wrap(args: &[String]) -> ExitCode {
    let mut config = adam_pod::Config {
        plugin: "hands".to_owned(),
        socket: Path::new(LAUNCHER_AT).join(adam_pod::SOCKET_NAME),
        gateway: None,
        ca: None,
        keys: BTreeMap::new(),
        program: PathBuf::from("/proc/self/exe"),
        image: image().into_iter().map(PathBuf::from).collect(),
        shut_out: adam_pod::waits::SHUT_OUT,
    };
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            panic!("a flag without a value: {pair:?}");
        };
        match flag.as_str() {
            "--gateway" => config.gateway = Some(value.into()),
            "--ca" => config.ca = Some(value.into()),
            "--runtime" => config.image.push(value.into()),
            "--key" => {
                let (name, path) = value.split_once('=').expect("name=path");
                config.keys.insert(name.to_owned(), path.into());
            }
            "--shut-out" => {
                config.shut_out = Duration::from_millis(value.parse().expect("milliseconds"));
            }
            _ => panic!("{flag}: not a flag"),
        }
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let ran = runtime.block_on(async {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminated = signal(SignalKind::terminate()).expect("signals");
        adam_pod::run(config, async move {
            terminated.recv().await;
        })
        .await
    });
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("the wrapper: {error}");
            ExitCode::FAILURE
        }
    }
}

pub struct Pod {
    folder: tempfile::TempDir,
    pub flags: Vec<String>,
    /// More arguments of bubblewrap.
    pub options: Vec<String>,
    container: Option<Child>,
    listener: UnixListener,
    launcher: Option<UnixStream>,
    _sockets: Vec<UnixListener>,
    starts: u32,
    /// What the container gets as its standard input, which a filter of `--seccomp 0` comes by.
    input: Option<fs::File>,
}

impl Drop for Pod {
    fn drop(&mut self) {
        if let Some(mut container) = self.container.take() {
            // It ends with its first process, and that with bubblewrap.
            let _ = container.kill();
            let _ = container.wait();
        }
    }
}

fn write(path: &Path, content: &str, mode: u32) {
    fs::write(path, content).expect("a file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("its mode");
}

impl Pod {
    pub fn new() -> Self {
        // The path of a socket is short.
        let folder = tempfile::Builder::new()
            .prefix("pod")
            .tempdir()
            .expect("a folder");
        let at = |name: &str| folder.path().join(name);
        for name in [
            "w", "w/hands", "keys", "ca", "gateway", "sockets", "work", "read", "other",
        ] {
            fs::create_dir(at(name)).expect("a folder");
        }
        write(&at("keys/model"), "the-key\n", 0o640);
        write(&at("ca/ca.pem"), "a CA", 0o640);
        write(&at("read/file"), "read", 0o640);
        write(&at("other/file"), "other", 0o640);
        write(&at("w/hands/token"), "the-token", 0o640);
        let sockets = ["gateway/gateway.sock", "sockets/node"]
            .map(|name| UnixListener::bind(at(name)).expect("a socket"))
            .into();
        let listener =
            UnixListener::bind(at("w/hands").join(adam_pod::SOCKET_NAME)).expect("listen");
        listener.set_nonblocking(true).expect("a socket");
        let flags = [
            "--key",
            &format!("model={KEY}"),
            "--ca",
            CA,
            "--gateway",
            GATEWAY,
        ]
        .map(str::to_owned)
        .into();
        Self {
            folder,
            flags,
            options: Vec::new(),
            container: None,
            listener,
            launcher: None,
            _sockets: sockets,
            starts: 0,
            input: None,
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn text(&self, name: &str) -> String {
        self.path(name).to_str().expect("a UTF-8 path").to_owned()
    }

    /// This program with `arguments` as the first process of the container.
    pub fn command(&self, arguments: &[&str]) -> Command {
        let own = std::env::current_exe().expect("this program");
        let mut command = Command::new("bwrap");
        command.args([
            "--unshare-user",
            "--unshare-pid",
            "--as-pid-1",
            "--die-with-parent",
        ]);
        command.args(["--cap-drop", "ALL"]);
        for path in image() {
            command.args(["--ro-bind", path, path]);
        }
        command.args([
            "--proc", "/proc", "--dev", "/dev", "--bind", "/dev/shm", "/dev/shm",
        ]);
        command
            .args(["--tmpfs", "/tmp", "--ro-bind"])
            .arg(own)
            .arg(PROGRAM);
        command.args(["--ro-bind", &self.text("w/hands"), LAUNCHER_AT]);
        command.args(["--ro-bind", &self.text("sockets"), "/run/adam/sockets"]);
        command.args(["--ro-bind", &self.text("read"), READ]);
        // What the wrapper is not told of it does not have either.
        for (name, path) in [("keys", KEY), ("ca", CA), ("gateway", GATEWAY)] {
            if self.flags.iter().any(|flag| flag.ends_with(path)) {
                let target = Path::new(path).parent().expect("a folder");
                command.args(["--ro-bind", &self.text(name)]).arg(target);
            }
        }
        command.args(["--bind", &self.text("work"), WORK]);
        command
            .args(&self.options)
            .arg("--")
            .arg(PROGRAM)
            .args(arguments);
        command
    }

    pub fn start_container(&mut self) {
        let flags: Vec<&str> = self.flags.iter().map(String::as_str).collect();
        let mut arguments = vec!["wrapper"];
        arguments.extend(flags);
        let input = self.input.take().map_or_else(Stdio::null, Stdio::from);
        let container = self.command(&arguments).stdin(input).spawn();
        self.container = Some(container.expect("bubblewrap"));
    }

    /// Takes the next wrapper and welcomes it. Returns what it said.
    pub fn meet(&mut self) -> wire::WrapperHello {
        let until = Instant::now() + PATIENCE;
        let stream = loop {
            match self.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < until, "no wrapper comes");
                    sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("take a wrapper: {error}"),
            }
        };
        stream.set_nonblocking(false).expect("a socket");
        stream.set_read_timeout(Some(PATIENCE)).expect("a socket");
        self.launcher = Some(stream);
        let wire::wrapper_to_launcher::Message::Hello(hello) = self.came().1 else {
            panic!("a wrapper begins with its name");
        };
        assert_eq!(hello.plugin, "hands");
        assert_eq!(hello.token, "the-token");
        let welcome = wire::launcher_to_wrapper::Welcome {};
        self.send(0, wire::launcher_to_wrapper::Request::Welcome(welcome), &[]);
        hello
    }

    pub fn start(&mut self) {
        self.start_container();
        self.meet();
    }

    /// Kills the container with all that is in it, as a cluster may.
    pub fn kill_container(&mut self) {
        let mut container = self.container.take().expect("a container");
        container.kill().expect("kill");
        container.wait().expect("reap");
    }

    /// Ends the connection, as a launcher that dies does.
    pub fn leave(&mut self) {
        self.launcher = None;
    }

    /// The next message of the wrapper.
    pub fn came(&mut self) -> (u64, wire::wrapper_to_launcher::Message) {
        let stream = self.launcher.as_mut().expect("a wrapper is there");
        let mut length = [0; 4];
        stream.read_exact(&mut length).expect("a message");
        let mut frame = vec![0; u32::from_be_bytes(length) as usize];
        stream.read_exact(&mut frame).expect("a message");
        let message = wire::WrapperToLauncher::decode(frame.as_slice()).expect("a message");
        (message.id, message.message.expect("a message"))
    }

    fn send(
        &mut self,
        id: u64,
        request: wire::launcher_to_wrapper::Request,
        files: &[BorrowedFd<'_>],
    ) {
        let message = wire::LauncherToWrapper {
            id,
            request: Some(request),
        };
        let body = message.encode_to_vec();
        let mut frame = u32::try_from(body.len())
            .expect("small")
            .to_be_bytes()
            .to_vec();
        frame.extend(body);
        let stream = self.launcher.as_mut().expect("a wrapper is there");
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !files.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(files)));
        }
        let sent = sendmsg(
            &*stream,
            &[IoSlice::new(&frame)],
            &mut control,
            SendFlags::empty(),
        )
        .expect("send");
        stream
            .write_all(frame.get(sent..).unwrap_or_default())
            .expect("send");
    }

    /// A start of the plugin that runs a probe, with all that a box may have.
    pub fn order(&mut self, probe: &[&str]) -> wire::StartPlugin {
        self.starts += 1;
        crate::core::order(PROGRAM, &format!("start-{}", self.starts), probe)
    }

    /// Has the wrapper start it. The error is what it says when it does not.
    pub fn run(&mut self, order: wire::StartPlugin) -> Result<Said, String> {
        use wire::wrapper_to_launcher::Message;
        let (ours, main) = UnixStream::pair().expect("sockets");
        let (_urgent_ours, urgent) = UnixStream::pair().expect("sockets");
        let request = wire::launcher_to_wrapper::Request::StartPlugin(order);
        self.send(
            u64::from(self.starts),
            request,
            &[main.as_fd(), urgent.as_fd()],
        );
        let answer = self.came();
        assert_eq!(answer.0, u64::from(self.starts));
        ours.set_read_timeout(Some(PATIENCE)).expect("a socket");
        match answer.1 {
            Message::PluginStarted(_) => Ok(Said(BufReader::new(ours))),
            Message::PluginNotStarted(refused) => Err(refused.reason),
            other => panic!("not an answer to a start: {other:?}"),
        }
    }

    pub fn end(&mut self, instance: &str, grace_ms: u32) {
        let request = wire::EndPlugin {
            plugin: "hands".to_owned(),
            instance: instance.to_owned(),
            grace_ms,
        };
        self.send(
            99,
            wire::launcher_to_wrapper::Request::EndPlugin(request),
            &[],
        );
    }

    pub fn next_end(&mut self) -> (u64, String, core::process_end::How) {
        let (id, message) = self.came();
        let wire::wrapper_to_launcher::Message::PluginEnded(ended) = message else {
            panic!("not an end: {message:?}");
        };
        let how = ended.end.and_then(|end| end.how).expect("how");
        (id, ended.instance, how)
    }

    /// How the container ended by itself.
    pub fn wait(&mut self) -> ExitStatus {
        let container = self.container.as_mut().expect("a container");
        let until = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = container.try_wait().expect("look at the container") {
                return status;
            }
            assert!(Instant::now() < until, "the container does not end");
            sleep(Duration::from_millis(20));
        }
    }

    /// Tells the wrapper that its container is to stop.
    fn terminate(&self) {
        let bubblewrap = self.container.as_ref().expect("a container").id();
        let children = fs::read_to_string(format!("/proc/{bubblewrap}/task/{bubblewrap}/children"))
            .expect("the children of bubblewrap");
        let first = children.split_whitespace().next().expect("the wrapper");
        let first = rustix::process::Pid::from_raw(first.parse().expect("a number"));
        rustix::process::kill_process(first.expect("a process"), rustix::process::Signal::TERM)
            .expect("signal");
    }
}

/// What reach says of a plugin that is kept in.
const OWN_ONLY: &[&str] = &[
    "IPv4: no",
    "IPv4 datagram: no",
    "IPv6: no",
    "netlink: no",
    "a pair of IPv4: no",
    "clone into a namespace: no",
    "clone3: no",
    "unshare: no",
    "setns: no",
    "io_uring: no",
    "shared memory: no",
    "message queue: no",
    "a semaphore: no",
    "its own abstract socket: yes",
    "the abstract socket of another: no",
    "the socket of the spec: yes",
    "the gateway: yes",
    "a signal to the wrapper: no",
    "the shared folder /dev/shm: no",
    "the key's file: no",
    "the launcher's token: no",
    "a folder that its spec does not name: no",
    "writing in a folder to read: no",
    "reading in a folder to read: yes",
    "writing in a folder to write: yes",
    "the CA: yes",
    "writing in /tmp: yes",
    "writing to /dev/null: yes",
    "a program of the system: yes",
];

pub fn reaches_only_its_own() {
    use std::os::linux::net::SocketAddrExt as _;
    let mut pod = Pod::new();
    let name = format!("adam-wrapper-{}", std::process::id());
    let address = std::os::unix::net::SocketAddr::from_abstract_name(&name).expect("a name");
    let _other = UnixListener::bind_addr(&address).expect("an abstract socket");

    // The same program in the same container without the wrapper reaches all of it: what the
    // wrapper's walls keep is there to be kept.
    let bare = pod
        .command(&["probe", "reach-bare", &name])
        .stdin(Stdio::null())
        .output()
        .expect("bubblewrap");
    let bare = String::from_utf8(bare.stdout).expect("text");
    assert_eq!(bare.lines().count(), OWN_ONLY.len(), "{bare}");
    for line in bare.lines() {
        // The mount keeps the writing, and no kernel gives this namespace the other.
        if line != "writing in a folder to read: no" {
            assert!(line.ends_with(": yes"), "without the wrapper: {line}");
        }
    }

    pod.start();
    let order = pod.order(&["reach", &name]);
    let mut plugin = pod.run(order).expect("started");
    assert_eq!(plugin.rest(), OWN_ONLY);
    let (id, instance, how) = pod.next_end();
    assert_eq!((id, instance.as_str()), (0, "start-1"));
    assert_eq!(how, core::process_end::How::ExitStatus(7));
}

pub fn starts_as_on_a_pc() {
    let mut pod = Pod::new();
    pod.start();
    let say = |pod: &mut Pod, change: &dyn Fn(&mut wire::StartPlugin), probe: &str| {
        let mut order = pod.order(&[probe]);
        change(&mut order);
        let lines = pod.run(order).expect("started").rest();
        pod.next_end();
        lines
    };
    let nothing = |_: &mut wire::StartPlugin| {};
    let environment = [
        "HOME=/tmp",
        "LANG=C.UTF-8",
        "LOGNAME=agent",
        "PATH=/usr/local/bin:/usr/bin:/bin",
        "TMPDIR=/tmp",
        "USER=agent",
    ];
    assert_eq!(say(&mut pod, &nothing, "environment"), environment);
    let secret = |order: &mut wire::StartPlugin| {
        let held = order.r#box.as_mut().expect("a box");
        held.secrets = vec![core::Secret {
            name: "token".to_owned(),
            hosts: held.hosts.clone(),
            placeholder: "a-placeholder-of-some-length".to_owned(),
        }];
    };
    let with_ca = say(&mut pod, &secret, "environment");
    assert!(
        with_ca.contains(&format!("SSL_CERT_FILE={CA}")),
        "{with_ca:?}"
    );
    assert_eq!(with_ca.len(), environment.len() + 5);

    let descriptors = say(&mut pod, &nothing, "descriptors");
    let kinds = [
        "0 /dev/null",
        "1 ",
        "2 ",
        "3 socket",
        "4 socket",
        "5 /memfd",
        "6 pipe",
    ];
    assert_eq!(descriptors.len(), kinds.len(), "{descriptors:?}");
    for (line, kind) in descriptors.iter().zip(kinds) {
        assert!(line.starts_with(kind), "{line} is not {kind}");
    }

    assert_eq!(say(&mut pod, &nothing, "key"), [""]);
    let brain = |order: &mut wire::StartPlugin| order.key = "model".to_owned();
    assert_eq!(say(&mut pod, &brain, "key"), ["the-key"]);

    let endpoint = |name: &str, path: &str| Endpoint {
        name: name.to_owned(),
        path: path.to_owned(),
    };
    let told = Start {
        name: "hands".to_owned(),
        endpoints: vec![
            endpoint("node", "/run/adam/sockets/node"),
            endpoint("gateway", GATEWAY),
        ],
        ..Start::default()
    };
    let bytes = told.encode_to_vec();
    assert_eq!(
        say(&mut pod, &nothing, "information"),
        [format!("{bytes:?}")]
    );
}

pub fn nothing_left_for_the_next() {
    let mut pod = Pod::new();
    write(&pod.path("work/kept"), "", 0o600);
    pod.start();
    for _ in 0..2 {
        let order = pod.order(&["temporary"]);
        assert_eq!(pod.run(order).expect("started").rest(), ["0 done"]);
        pod.next_end();
    }
    // A link that the plugin made leads out of /tmp, and is removed alone.
    assert!(pod.path("work/kept").exists());
}

pub fn ended_with_its_children() {
    let mut pod = Pod::new();
    pod.start();
    let order = pod.order(&["children"]);
    let mut plugin = pod.run(order).expect("started");
    assert_eq!(plugin.line(), "up");
    pod.end("start-1", 100);
    // Nobody of the plugin holds its socket any more.
    assert_eq!(plugin.rest(), Vec::<String>::new());
    let (id, _, how) = pod.next_end();
    assert_eq!((id, how), (99, core::process_end::How::Signal(9)));
    // Asked again, the same end is told.
    pod.end("start-1", 0);
    assert_eq!(pod.next_end().2, core::process_end::How::Signal(9));
    pod.end("another", 0);
    assert_eq!(
        pod.next_end().2,
        core::process_end::How::Lost(core::Lost {})
    );

    // What a plugin leaves ends with it.
    let order = pod.order(&["leave"]);
    let mut plugin = pod.run(order).expect("started");
    assert_eq!(plugin.rest(), ["left"]);
    assert_eq!(pod.next_end().2, core::process_end::How::ExitStatus(7));
}

pub fn outlives_its_launcher() {
    let mut pod = Pod::new();
    pod.start();
    let order = pod.order(&["stay"]);
    let mut plugin = pod.run(order).expect("started");
    assert_eq!(plugin.line(), "up");
    pod.leave();
    let hello = pod.meet();
    assert_eq!(hello.running.expect("it runs").instance, "start-1");
    let order = pod.order(&["stay"]);
    let refused = pod.run(order).err().expect("one runs already");
    assert!(refused.contains("still runs"), "{refused}");
    pod.end("start-1", 0);
    assert_eq!(pod.next_end().1, "start-1");
}

pub fn stops_with_its_container() {
    let mut pod = Pod::new();
    pod.start();
    let order = pod.order(&["stay"]);
    let mut plugin = pod.run(order).expect("started");
    assert_eq!(plugin.line(), "up");
    pod.terminate();
    // The core has this long to end it. Here it does.
    pod.end("start-1", 0);
    assert_eq!(pod.next_end().2, core::process_end::How::Signal(9));
    assert!(pod.wait().success());
}

pub fn ends_when_shut_out() {
    let mut pod = Pod::new();
    pod.flags
        .extend(["--shut-out".to_owned(), "500".to_owned()]);
    // Somebody listens and never answers.
    pod.start_container();
    let mut kept = Vec::new();
    let until = Instant::now() + PATIENCE;
    while pod
        .container
        .as_mut()
        .expect("a container")
        .try_wait()
        .expect("look")
        .is_none()
    {
        if let Ok((stream, _)) = pod.listener.accept() {
            // Closed at once: no answer.
            kept.push(stream.shutdown(std::net::Shutdown::Both));
        }
        assert!(Instant::now() < until, "the container does not end");
        sleep(Duration::from_millis(10));
    }
    assert!(!pod.wait().success());
}

pub fn not_for_root() {
    let mut pod = Pod::new();
    pod.options = ["--uid", "0", "--gid", "0"].map(str::to_owned).into();
    pod.start_container();
    assert!(!pod.wait().success());
}

pub fn holds_no_more() {
    let refusal = |change: &dyn Fn(&mut Pod)| {
        let mut pod = Pod::new();
        change(&mut pod);
        pod.start();
        let order = pod.order(&["environment"]);
        pod.run(order).err().expect("refused")
    };
    let more = refusal(&|pod| {
        pod.options = vec![
            "--ro-bind".to_owned(),
            pod.text("other"),
            "/run/more".to_owned(),
        ];
    });
    assert!(more.contains("/run/more"), "{more}");
    // A socket that the spec does not name, beside the one that it does.
    let named = refusal(&|pod| {
        let extra = UnixListener::bind(pod.path("sockets/extra")).expect("a socket");
        std::mem::forget(extra);
    });
    assert!(named.contains("extra"), "{named}");
}

pub fn refuses_starts() {
    let mut pod = Pod::new();
    pod.start();
    let mut refused = |change: &dyn Fn(&mut wire::StartPlugin), why: &str| {
        let mut order = pod.order(&["environment"]);
        change(&mut order);
        let said = pod.run(order).err().expect("refused");
        assert!(said.contains(why), "{said:?} does not say {why:?}");
    };
    let folder = |target: &'static str, writable: bool| {
        move |order: &mut wire::StartPlugin| {
            order.r#box.as_mut().expect("a box").folders = vec![core::Folder {
                source: String::new(),
                target: target.to_owned(),
                writable,
            }];
        }
    };
    refused(
        &|o| o.plugin = "eyes".to_owned(),
        "this container is for hands",
    );
    refused(&|o| o.instance.clear(), "has no name");
    refused(
        &|o| o.command_box = Some(core::Box::default()),
        "no boxes of commands",
    );
    refused(
        &|o| o.r#box.as_mut().expect("a box").hosts.clear(),
        "names no host",
    );
    refused(
        &|o| o.program.as_mut().expect("a program").path = "program".to_owned(),
        "absolute",
    );
    refused(
        &|o| o.program.as_mut().expect("a program").digest = vec![0; 32].into(),
        "another digest",
    );
    refused(&folder("/run/none", false), "a folder for the box");
    refused(&folder("/run/../run/adam/work", true), "clean");
    refused(&folder("/etc", false), "nothing can be put at");
    refused(&folder("/run", false), "holds what the plugin may not have");
    refused(&folder(WORK, false), "mounted for writing");
    refused(&|o| o.key = "other".to_owned(), "not given the key");
    refused(
        &|o| o.r#box.as_mut().expect("a box").sockets[0].name = "gone".to_owned(),
        "a socket for the box",
    );
    // After all of them it still starts one.
    let order = pod.order(&["stay"]);
    assert!(pod.run(order).is_ok());
}

pub fn gives_no_rights() {
    let mut pod = Pod::new();
    pod.start();
    let order = pod.order(&["rights"]);
    let processes = format!("processes: {}", adam_box::MAX_TASKS);
    assert_eq!(
        pod.run(order).expect("started").rest(),
        [
            "CapPrm: 0000000000000000",
            "CapEff: 0000000000000000",
            "NoNewPrivs: 1",
            "Seccomp: 2",
            &processes,
            "the wrapper's memory: no",
        ]
    );
}

pub fn empties_nothing_mounted_in_tmp() {
    let mut pod = Pod::new();
    write(&pod.path("other/kept"), "kept", 0o600);
    pod.options = vec![
        "--bind".to_owned(),
        pod.text("other"),
        "/tmp/held".to_owned(),
    ];
    // The test says that the mount is the runtime's, so that emptying is what refuses.
    pod.flags
        .extend(["--runtime".to_owned(), "/tmp/held".to_owned()]);
    pod.start();
    let order = pod.order(&["environment"]);
    let refused = pod.run(order).err().expect("refused");
    assert!(refused.contains("a mount in it at /tmp/held"), "{refused}");
    assert!(pod.path("other/kept").exists());
}

/// A node that cannot keep plugins apart, as the calls of Landlock are not there.
pub fn starts_nothing_without_landlock() {
    let mut pod = Pod::new();
    let closed = [libc::SYS_landlock_create_ruleset].map(|n| u32::try_from(n).expect("a call"));
    let filter = adam_box::filter(
        &[libc::AF_UNIX, libc::AF_INET].map(libc::c_int::cast_unsigned),
        &closed,
    )
    .expect("a filter for this architecture");
    write(&pod.path("filter"), "", 0o600);
    fs::write(pod.path("filter"), filter).expect("written");
    pod.input = Some(fs::File::open(pod.path("filter")).expect("the filter"));
    pod.options = ["--seccomp", "0"].map(str::to_owned).into();
    pod.start();
    let order = pod.order(&["environment"]);
    let said = pod.run(order).err().expect("refused");
    assert!(said.contains("Linux 6.12 or later"), "{said}");
}

/// A launcher's socket that has no room for a connection more, as others came first.
pub fn waits_in_line() {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    let mut pod = Pod::new();
    pod.flags
        .extend(["--shut-out".to_owned(), "500".to_owned()]);
    let path = pod.path("w/hands").join(adam_pod::SOCKET_NAME);
    let full = pod.path("w/hands/full");
    let unix = |flags| {
        rustix::net::socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)
            .expect("a socket")
    };
    let address = SocketAddrUnix::new(&full).expect("an address");
    let listener = unix(SocketFlags::CLOEXEC);
    rustix::net::bind(&listener, &address).expect("bound");
    rustix::net::listen(&listener, 1).expect("listens");
    let mut others = Vec::new();
    loop {
        let other = unix(SocketFlags::CLOEXEC | SocketFlags::NONBLOCK);
        if rustix::net::connect(&other, &address).is_err() {
            break;
        }
        others.push(other);
    }
    fs::rename(&full, &path).expect("in its place");
    pod.listener = UnixListener::from(listener);

    pod.start_container();
    // Who failed and tried again would have given up by now.
    sleep(Duration::from_secs(2));
    assert!(
        pod.container
            .as_mut()
            .expect("a container")
            .try_wait()
            .expect("look")
            .is_none(),
        "the wrapper gave up"
    );
    // Those before it are taken, and then it is heard.
    for _ in &others {
        pod.listener.accept().expect("one of the others");
    }
    pod.listener.set_nonblocking(true).expect("a socket");
    pod.meet();
}
