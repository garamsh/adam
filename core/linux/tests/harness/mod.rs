//! A body with its real programs for a test: the Rust launcher, this core, the text brain, the sandbox and the part of
//! the host, and a fake model that the text brain reaches over TLS.
//!
//! Needs the other programs built beside the core's own, `ADAM_SLUICE`, Docker (a gateway opens no address of its own
//! machine, so a container carries the connections to the fake model), and `ADAM_BOT_CA`, a folder with `ca.pem` and
//! `ca.key` of an authority that this machine's store of certificates trusts.

use std::fs;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use adam_conformance::suite::model::FakeModel;
use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{
    ConfigureRequest, Host, KindPackage, Plugin, ReadEventsRequest, SayRequest, Spec, event::Data,
    read_events_response::Message as Read,
};
use adam_contract::core::v1beta1::{Box as Contents, Folder, Program};
use adam_contract::text::v1beta1::Heard;
use prost::Message as _;
use prost_types::{ListValue, Struct, Value, value::Kind};
use rcgen::{CertificateParams, Issuer, KeyPair};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use tokio::net::{TcpStream, UnixListener};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tonic::transport::Channel;

const TEXT: &[u8] = include_bytes!("../../../../contract/kinds/packages/text.v1beta2.binpb");
const COMMAND: &[u8] = include_bytes!("../../../../contract/kinds/packages/command.v1beta2.binpb");
const FILES: &[u8] = include_bytes!("../../../../contract/kinds/packages/files.v1beta2.binpb");

/// Ends what it started, by its number alone.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let pid = rustix::process::Pid::from_child(&self.0);
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        let _ = self.0.wait();
    }
}

fn programs() -> PathBuf {
    let core = Path::new(env!("CARGO_BIN_EXE_adam-core-linux"));
    core.parent().unwrap().to_owned()
}

fn program(name: &str) -> Program {
    let path = programs().join(name);
    let digest = Sha256::digest(fs::read(&path).unwrap()).to_vec();
    Program {
        path: path.to_str().unwrap().to_owned(),
        digest: digest.into(),
        arguments: Vec::new(),
    }
}

fn text(value: &str) -> Value {
    Value {
        kind: Some(Kind::StringValue(value.to_owned())),
    }
}

fn number(value: f64) -> Value {
    Value {
        kind: Some(Kind::NumberValue(value)),
    }
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Struct {
    Struct {
        fields: fields.map(|(name, value)| (name.to_owned(), value)).into(),
    }
}

/// Runs a program to its end and gives what it printed.
fn run(program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{program} {arguments:?}: {said}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// A container that carries the connections to its port on to the socket `socket` in `folder`.
struct Forwarder {
    id: String,
    image: String,
}

impl Forwarder {
    fn start(folder: &Path) -> Self {
        let program = folder.join("forward");
        let built = Command::new("go")
            .args(["build", "-o"])
            .arg(&program)
            .arg("github.com/garamsh/adam/tests/reach/forward")
            // Static, for a container that holds nothing else.
            .env("CGO_ENABLED", "0")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .unwrap();
        assert!(built.success());
        // Tests of one program run side by side, and two imports to one name can fail.
        static IMAGES: AtomicU32 = AtomicU32::new(0);
        let number = IMAGES.fetch_add(1, Ordering::Relaxed);
        let image = format!("adam-test-first:{}-{number}", std::process::id());
        let archive = folder.join("image.tar");
        let (archive, from) = (archive.to_str().unwrap(), folder.to_str().unwrap());
        run("tar", &["-C", from, "-cf", archive, "forward"]);
        run("docker", &["import", archive, &image]);
        let volume = format!("{from}:/reach:ro");
        let id = run(
            "docker",
            &[
                "run",
                "--detach",
                "--read-only",
                "--cap-drop=ALL",
                "--security-opt=no-new-privileges",
                "--user=65534:65534",
                "--volume",
                &volume,
                &image,
                "/forward",
                ":8443=/reach/socket",
            ],
        );
        Self { id, image }
    }

    fn address(&self) -> String {
        let form = "{{.NetworkSettings.Networks.bridge.IPAddress}}";
        run("docker", &["inspect", "--format", form, &self.id])
    }
}

impl Drop for Forwarder {
    fn drop(&mut self) {
        run("docker", &["rm", "--force", &self.id]);
        run("docker", &["rmi", "--force", &self.image]);
    }
}

/// Serves TLS as `ip` on `socket` and hands what comes to `to`, signed by the authority that the machine trusts.
fn secured(socket: &Path, ip: &str, to: String) {
    let authority =
        std::env::var_os("ADAM_BOT_CA").expect("ADAM_BOT_CA is the folder of an authority");
    let read = |file: &str| fs::read_to_string(Path::new(&authority).join(file)).unwrap();
    let authority_key = KeyPair::from_pem(&read("ca.key")).unwrap();
    let issuer = Issuer::from_ca_cert_pem(&read("ca.pem"), authority_key).unwrap();
    let key = KeyPair::generate().unwrap();
    let signed = CertificateParams::new(vec![ip.to_owned()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    let config = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![signed.der().clone()],
            PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(std::sync::Arc::new(config));
    let listener = UnixListener::bind(socket).unwrap();
    // The container's user is nobody.
    fs::set_permissions(socket, fs::Permissions::from_mode(0o666)).unwrap();
    tokio::spawn(async move {
        while let Ok((from, _)) = listener.accept().await {
            let (acceptor, to) = (acceptor.clone(), to.clone());
            tokio::spawn(async move {
                let mut from = acceptor.accept(from).await?;
                let mut to = TcpStream::connect(to).await?;
                tokio::io::copy_bidirectional(&mut from, &mut to).await
            });
        }
    });
}

fn settings(model: &str) -> Struct {
    let one = object([
        ("provider", text("anthropic")),
        ("name", text("test-model")),
        ("window_tokens", number(200_000.0)),
        ("max_answer_tokens", number(1_000.0)),
    ]);
    let models = ListValue {
        values: vec![Value {
            kind: Some(Kind::StructValue(one)),
        }],
    };
    object([
        ("instructions", text("You answer.")),
        (
            "models",
            Value {
                kind: Some(Kind::ListValue(models)),
            },
        ),
        ("results_folder", text("results")),
        ("base_url", text(&format!("https://{model}"))),
    ])
}

fn spec(work: &Path, model: &str) -> Spec {
    let plugin = |name: &str, binary: &str| Plugin {
        name: name.to_owned(),
        program: Some(program(binary)),
        ..Plugin::default()
    };
    let folder = Folder {
        source: work.to_str().unwrap().to_owned(),
        target: "/work".to_owned(),
        writable: true,
    };
    let shell = Plugin {
        command_box: Some(Contents {
            folders: vec![folder],
            ..Contents::default()
        }),
        ..plugin("shell", "adam-sandbox")
    };
    let mind = Plugin {
        remembers: true,
        key: "model".to_owned(),
        settings: Some(settings(model)),
        r#box: Some(Contents {
            hosts: vec![model.to_owned()],
            private_hosts: vec![model.to_owned()],
            ..Contents::default()
        }),
        ..plugin("mind", "adam-brain-llm")
    };
    Spec {
        name: "demo".to_owned(),
        plugins: vec![plugin("desk", "adam-host"), shell, mind],
        // Who writes the spec brings the common kinds: the core knows none.
        kinds: [TEXT, COMMAND, FILES]
            .map(|package| KindPackage {
                package: package.to_vec().into(),
            })
            .into(),
        host: Some(Host {
            from: "desk".to_owned(),
            trusted_sources: vec!["person".to_owned()],
            ..Host::default()
        }),
        ..Spec::default()
    }
}

/// The number and the name of each program that runs below the process `of`.
fn below(of: u32) -> Vec<(i32, String)> {
    let all: Vec<(u32, u32, String)> = fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            let id: u32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = fs::read_to_string(entry.path().join("stat")).ok()?;
            let (name, rest) = stat.split_once('(')?.1.rsplit_once(')')?;
            let parent = rest.split_whitespace().nth(1)?.parse().ok()?;
            Some((id, parent, name.to_owned()))
        })
        .collect();
    let mut found = vec![of];
    let mut names = Vec::new();
    let mut at = 0;
    while at < found.len() {
        for (id, parent, name) in &all {
            if *parent == found[at] {
                found.push(*id);
                names.push((i32::try_from(*id).unwrap(), name.clone()));
            }
        }
        at += 1;
    }
    names
}

fn start_core(body: &Path) -> Process {
    let core = Command::new(env!("CARGO_BIN_EXE_adam-core-linux"))
        .arg(body)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    Process(core)
}

/// A client of the body, once it is served.
async fn client_of(body: &Path) -> BodyServiceClient<Channel> {
    let address = format!("unix:{}", body.join("body.sock").display());
    let waiting = async {
        loop {
            if let Ok(client) = BodyServiceClient::connect(address.clone()).await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(20), waiting).await;
    waited.expect("body.sock is not served")
}

/// The events from the first one on, up to the one that `is_last` says.
async fn read_until(
    client: &mut BodyServiceClient<Channel>,
    fake: &FakeModel,
    body: &Path,
    mut is_last: impl FnMut(&Data) -> bool,
) -> Vec<Data> {
    let request = ReadEventsRequest {
        after: 0,
        types: Vec::new(),
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    let mut seen = Vec::new();
    let reading = async {
        loop {
            let next = events.message().await.unwrap().unwrap().message.unwrap();
            let Read::Event(event) = next else {
                panic!("{next:?}");
            };
            println!("event: {:?}", event.data);
            let data = event.data.unwrap();
            let last = is_last(&data);
            seen.push(data);
            if last {
                return;
            }
        }
    };
    let read = tokio::time::timeout(Duration::from_secs(90), reading).await;
    read.unwrap_or_else(|_| {
        logs(body);
        panic!("not there after {} asks of the model", fake.requests());
    });
    seen
}

/// What the parts wrote, for who reads why the test failed.
fn logs(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            logs(&path);
        } else if path.extension().is_some_and(|it| it == "log")
            || path.to_string_lossy().contains("log")
        {
            println!(
                "== {}\n{}",
                path.display(),
                String::from_utf8_lossy(&fs::read(&path).unwrap_or_default())
            );
        }
    }
}

/// A body that runs, configured with its three parts. The fields are ended in the order they are written in: the core
/// before the launcher.
pub struct Body {
    pub client: BodyServiceClient<Channel>,
    pub fake: FakeModel,
    core: Process,
    launcher: Process,
    _forwarder: Forwarder,
    folder: TempDir,
    // A folder for commands is no part of the folder that the body is in.
    work: TempDir,
    _reach: TempDir,
}

impl Body {
    pub async fn start() -> Self {
        Self::start_in(&std::env::temp_dir()).await
    }

    /// A body whose own folder is below `parent`.
    pub async fn start_in(parent: &Path) -> Self {
        let folder = tempfile::tempdir_in(parent).unwrap();
        let work = tempfile::tempdir().unwrap();
        let body = folder.path().join("body");
        fs::DirBuilder::new().mode(0o700).create(&body).unwrap();
        fs::write(folder.path().join("key"), "not-a-key\n").unwrap();

        let reach = tempfile::tempdir().unwrap();
        // Readable by the container's user.
        fs::set_permissions(reach.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let fake = FakeModel::start("not-a-key").await.unwrap();
        let forwarder = Forwarder::start(reach.path());
        let ip = forwarder.address();
        let socket = reach.path().join("socket");
        secured(&socket, &ip, fake.address().to_owned());
        let model = format!("{ip}:8443");

        // The launcher finds its sluice beside itself.
        let sluice = std::env::var("ADAM_SLUICE").expect("ADAM_SLUICE is the path of a sluice");
        let bin = folder.path().join("bin");
        fs::create_dir(&bin).unwrap();
        fs::copy(programs().join("adam-launcher"), bin.join("adam-launcher")).unwrap();
        fs::copy(sluice, bin.join("sluice")).unwrap();

        let launcher = start_launcher(folder.path()).await;
        let core = start_core(&body);
        let mut client = client_of(&body).await;
        let configure = ConfigureRequest {
            spec: spec(work.path(), &model).encode_to_vec().into(),
            replaces: 0,
        };
        client.configure(configure).await.unwrap();
        Self {
            client,
            fake,
            core,
            launcher,
            _forwarder: forwarder,
            folder,
            work,
            _reach: reach,
        }
    }

    /// The folder that the commands and the files are in, `/work` to the parts.
    /// The files that the body and the launcher keep which hold `text`. Those that only root reads are not looked at.
    pub fn holding(&self, text: &str) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut folders = vec![self.folder.path().to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    folders.push(entry.path());
                } else if kind.is_file()
                    && fs::read(entry.path()).is_ok_and(|bytes| {
                        bytes.windows(text.len()).any(|at| at == text.as_bytes())
                    })
                {
                    found.push(entry.path());
                }
            }
        }
        found
    }

    pub fn work(&self) -> &Path {
        self.work.path()
    }

    pub async fn say(&mut self, key: &str, said: &str) {
        self.try_say(key, said).await.unwrap();
    }

    /// Says it, and gives what the body answered when it did not take it.
    pub async fn try_say(&mut self, key: &str, said: &str) -> Result<(), tonic::Code> {
        let say = SayRequest {
            key: key.to_owned(),
            brain: String::new(),
            source: "person".to_owned(),
            heard: Some(Heard {
                text: said.to_owned(),
                ..Heard::default()
            }),
        };
        let taken = self.client.say(say).await;
        taken.map(drop).map_err(|status| status.code())
    }

    /// The events from the first one on, up to the one that `is_last` says.
    pub async fn read_until(&mut self, is_last: impl FnMut(&Data) -> bool) -> Vec<Data> {
        let folder = self.folder.path().join("body");
        read_until(&mut self.client, &self.fake, &folder, is_last).await
    }

    /// `kill -9` of the core, which is then started again.
    pub async fn kill_core(&mut self) {
        let body = self.folder.path().join("body");
        self.core.0.kill().unwrap();
        self.core.0.wait().unwrap();
        self.core = start_core(&body);
        self.client = client_of(&body).await;
    }

    /// `kill -9` of the launcher. The core ends with it, and both are then started again.
    pub async fn kill_launcher(&mut self) {
        self.launcher.0.kill().unwrap();
        self.launcher.0.wait().unwrap();
        let ended = async {
            while self.core.0.try_wait().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(20), ended).await;
        waited.expect("the core did not end with its launcher");
        self.launcher = start_launcher(self.folder.path()).await;
        let body = self.folder.path().join("body");
        self.core = start_core(&body);
        self.client = client_of(&body).await;
    }

    /// `kill -9` of the part that runs the program `name`, which whoever runs the body starts again.
    pub fn kill_part(&self, name: &str) {
        let running = below(self.launcher.0.id());
        let (id, _) = running
            .iter()
            .find(|(_, it)| it == name)
            .unwrap_or_else(|| panic!("no {name} in {running:?}"));
        let id = rustix::process::Pid::from_raw(*id).unwrap();
        rustix::process::kill_process(id, rustix::process::Signal::KILL).unwrap();
    }

    /// Takes every part out of the spec and waits until they are gone. The parts are ended before the launcher is:
    /// one that is left takes up with the next launcher.
    pub async fn end(mut self) {
        let launcher = self.launcher.0.id();
        let names = || {
            below(launcher)
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
        };
        let running = names();
        for part in ["adam-host", "adam-sandbox", "adam-brain-llm"] {
            assert!(running.iter().any(|name| name == part), "{running:?}");
        }
        let nothing = Spec {
            name: "demo".to_owned(),
            ..Spec::default()
        };
        let configure = ConfigureRequest {
            spec: nothing.encode_to_vec().into(),
            replaces: 1,
        };
        self.client.configure(configure).await.unwrap();
        // Who watches the body is told that the units are gone.
        let is_gone = |data: &Data, name: &str| matches!(data, Data::Unit(unit) if unit.unit == name && !unit.registered);
        let seen = self.read_until(|data| is_gone(data, "shell/shell")).await;
        assert!(seen.iter().any(|data| is_gone(data, "desk")));
        let ended = async {
            while names().iter().any(|name| name.starts_with("adam-")) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(30), ended).await;
        waited.unwrap_or_else(|_| panic!("still there: {:?}", names()));
    }
}

async fn start_launcher(folder: &Path) -> Process {
    let launcher = Command::new("sh")
        .args(["-c", "exec \"$0\" --dir \"$1\" --key model=3 3<\"$2\""])
        .arg(folder.join("bin/adam-launcher"))
        .arg(folder.join("body"))
        .arg(folder.join("key"))
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let launcher = Process(launcher);
    // One that was killed leaves its socket file, so the file says nothing.
    let socket = folder.join("body/launcher.sock");
    let waiting = async {
        while UnixStream::connect(&socket).is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(20), waiting).await;
    waited.unwrap_or_else(|_| panic!("no {}", socket.display()));
    launcher
}
