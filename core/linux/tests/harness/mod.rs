//! A body with its real programs for a test: the Rust launcher, this core, the text brain, the sandbox and the part of
//! the host, and a fake model that the text brain reaches over TLS.
//!
//! Needs the other programs built beside the core's own, `ADAM_SLUICE`, Docker (a gateway opens no address of its own
//! machine, so a container carries the connections to the fake model), and `ADAM_BOT_CA`, a folder with `ca.pem` and
//! `ca.key` of an authority that this machine's store of certificates trusts.

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead as _, BufReader};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use adam_box::{Record, Status};
use adam_conformance_link::fake::model::FakeModel;
use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{
    CancelRequest, ConfigureRequest, EventLimits, ForgetRequest, GetStatusRequest, HaltRequest,
    Host, KindPackage, Plugin, ReadEventsRequest, ResumeRequest, SayRequest, Spec, event::Data,
    read_events_response::Message as Read,
};
use adam_contract::core::v1beta1::{Box as Contents, Folder, Program, Secret};
use adam_contract::text::v1beta2::Heard;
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
use tonic::transport::{Channel, Endpoint};

const TEXT: &[u8] = include_bytes!("../../../../contract/kinds/packages/text.v1beta2.binpb");
const COMMAND: &[u8] = include_bytes!("../../../../contract/kinds/packages/command.v1beta2.binpb");
const FILES: &[u8] = include_bytes!("../../../../contract/kinds/packages/files.v1beta2.binpb");
const TOOL_HOST: &str = "tools.test";
const FAR_HOST: &str = "far.test";
const TOOLS: &[u8] = include_bytes!("../../../../contract/kinds/packages/tools.v1alpha2.binpb");

/// Ends what it started, by its number alone.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let pid = rustix::process::Pid::from_child(&self.0);
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        let _ = self.0.wait();
    }
}

fn takes(path: &Path) -> u64 {
    // What goes away while it is looked at takes nothing.
    let Ok(found) = fs::symlink_metadata(path) else {
        return 0;
    };
    let entries = fs::read_dir(path).into_iter().flatten().flatten();
    let below: u64 = entries.map(|entry| takes(&entry.path())).sum();
    256 + found.blocks() * 512 + if found.is_dir() { below } else { 0 }
}

/// Writes the rows and the bytes of each table of the core's database, as a copy of its files
/// holds them.
fn tables(body: &Path, report: &mut String) -> Result<(), Box<dyn std::error::Error>> {
    let copy = tempfile::tempdir()?;
    for file in ["core.db", "core.db-wal"] {
        if body.join(file).exists() {
            fs::copy(body.join(file), copy.path().join(file))?;
        }
    }
    let database = rusqlite::Connection::open(copy.path().join("core.db"))?;
    for pragma in ["page_count", "freelist_count"] {
        let pages: i64 = database.query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))?;
        writeln!(report, "database {pragma}: {pages}")?;
    }
    let names = |sql: &str| -> Result<Vec<String>, rusqlite::Error> {
        let mut select = database.prepare(sql)?;
        select.query_map([], |row| row.get(0))?.collect()
    };
    for table in names("SELECT name FROM sqlite_schema WHERE type = 'table'")? {
        let columns = names(&format!("SELECT name FROM pragma_table_info('{table}')"))?;
        let bytes = columns
            .iter()
            .map(|column| format!("ifnull(length(\"{column}\"), 0)"))
            .collect::<Vec<_>>()
            .join(" + ");
        let sql = format!("SELECT count(*), CAST(total({bytes}) AS INTEGER) FROM \"{table}\"");
        let (rows, bytes): (i64, i64) =
            database.query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
        writeln!(report, "table {table}: {rows} rows, {bytes} bytes")?;
    }
    Ok(())
}

/// The folder of the built programs, which a test of any package is built somewhere below.
fn programs() -> PathBuf {
    let test = std::env::current_exe().unwrap();
    let mut above = test.ancestors();
    let built = above.find(|folder| folder.join("adam-launcher").is_file());
    built.expect("the launcher is built").to_owned()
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
    /// Carries port 8443 to the socket `socket` in `folder`, 8444 to `tools` there, and 8445 to `far`.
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
        // Bodies that run side by side each remove their own.
        static NTH: AtomicU32 = AtomicU32::new(0);
        let nth = NTH.fetch_add(1, Ordering::Relaxed);
        let image = format!("adam-test-first:{}-{nth}", std::process::id());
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
                ":8444=/reach/tools",
                ":8445=/reach/far",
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
fn secured(socket: &Path, name: &str, to: String) {
    let authority =
        std::env::var_os("ADAM_BOT_CA").expect("ADAM_BOT_CA is the folder of an authority");
    let read = |file: &str| fs::read_to_string(Path::new(&authority).join(file)).unwrap();
    let authority_key = KeyPair::from_pem(&read("ca.key")).unwrap();
    let issuer = Issuer::from_ca_cert_pem(&read("ca.pem"), authority_key).unwrap();
    let key = KeyPair::generate().unwrap();
    let signed = CertificateParams::new(vec![name.to_owned()])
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

/// A box that reaches `server` with the secret `name`: the gateway speaks TLS only to a host that a
/// secret of the box is for.
fn with_secret(name: &str, server: &str) -> Contents {
    Contents {
        hosts: vec![server.to_owned()],
        private_hosts: vec![server.to_owned()],
        secrets: vec![Secret {
            name: name.to_owned(),
            hosts: vec![server.to_owned()],
            placeholder: "the-place-of-the-key".to_owned(),
        }],
        ..Contents::default()
    }
}

/// A computer that is no box of this machine: a part reaches a server, which runs the commands in the work folder.
#[derive(Clone, Copy)]
pub struct Far {
    /// The program of the part.
    pub part: &'static str,
    /// The program of the server, below the folder of the built programs. It takes the work folder and prints its URL.
    pub server: &'static str,
    /// The token that the server takes.
    pub token: &'static str,
    /// What the part is set to beside the `url`, the `secret` and the `folder`.
    pub settings: &'static [(&'static str, &'static str)],
}

/// The computer of the body: a box of this machine, or the one `far` of the server at an address.
fn spec(work: &Path, model: &str, tools: Option<&str>, far: Option<(Far, &str)>) -> Spec {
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
    let shell = match far {
        None => shell,
        Some((far, address)) => {
            let mut settings = object([
                ("url", text(&format!("https://{address}"))),
                ("secret", text("far")),
                ("folder", text(work.to_str().unwrap())),
            ]);
            for (name, value) in far.settings {
                settings.fields.insert((*name).to_owned(), text(value));
            }
            Plugin {
                settings: Some(settings),
                r#box: Some(with_secret("far", address)),
                ..plugin("shell", far.part)
            }
        }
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
    let mut plugins = vec![plugin("desk", "adam-host"), shell, mind];
    if let Some(server) = tools {
        let url = format!("https://{server}/mcp");
        let key = Value {
            kind: Some(Kind::StructValue(object([("secret", text("notes"))]))),
        };
        plugins.push(Plugin {
            settings: Some(object([
                ("url", text(&url)),
                ("call_timeout_ms", number(20_000.0)),
                ("key", key),
            ])),
            r#box: Some(with_secret("notes", server)),
            ..plugin("notes", "adam-tools")
        });
    }
    Spec {
        name: "demo".to_owned(),
        plugins,
        // Who writes the spec brings the common kinds: the core knows none.
        kinds: [TEXT, COMMAND, FILES, TOOLS]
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

/// Waits until `done`, within a minute.
pub async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let waiting = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(60), waiting).await;
    waited.unwrap_or_else(|_| panic!("{what} was not within a minute"));
}

/// Lets the supervisor that is held go, and waits for its end.
pub async fn let_go(record: &Record) {
    assert!(record.supervisor().unwrap().is_some(), "nobody is held");
    fs::remove_file(record.path().join("stop-at")).unwrap();
    until("the end of the supervisor", || {
        record.supervisor().unwrap().is_none()
    })
    .await;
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

/// The server of `far` with its computer in `folder`, and the address that it serves.
fn start_far(far: Far, folder: &Path) -> (Process, String) {
    let mut server = Command::new(programs().join(far.server))
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap_or_else(|_| panic!("{} is built", far.server));
    let mut url = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut url)
        .unwrap();
    let address = url.trim().strip_prefix("http://").expect("its URL");
    (Process(server), address.to_owned())
}

fn start_core(body: &Path) -> Process {
    let core = Command::new(programs().join("adam-core-linux"))
        .arg(body)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    Process(core)
}

/// A client of the body, which connects when it is first called and again after a death.
fn client_of(body: &Path) -> BodyServiceClient<Channel> {
    let address = format!("unix:{}", body.join("body.sock").display());
    let channel = Endpoint::from_shared(address).unwrap().connect_lazy();
    BodyServiceClient::new(channel)
}

/// Whether the answer says nothing but that who was asked is gone.
fn is_gone(status: &tonic::Status) -> bool {
    use tonic::Code::{Cancelled, Unavailable, Unknown};
    matches!(status.code(), Cancelled | Unavailable | Unknown)
}

/// Whether the process is stopped, as one at a stop point is.
fn is_stopped(process: &Process) -> bool {
    is_in_state_t(process.0.id())
}

fn is_in_state_t(id: u32) -> bool {
    let stat = fs::read_to_string(format!("/proc/{id}/stat")).unwrap_or_default();
    stat.rsplit_once(") ")
        .is_some_and(|(_, rest)| rest.starts_with('T'))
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
/// What the body reaches beside its model.
#[derive(Clone, Copy)]
enum Reached {
    Nothing,
    ToolServer,
    Far(Far),
}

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
    /// The part and the server of a computer that is no box of this machine.
    far: Option<(&'static str, Process)>,
    /// How often the program that has the stop point came to it.
    deaths: u32,
}

impl Body {
    pub async fn start() -> Self {
        Self::start_in(&std::env::temp_dir()).await
    }

    /// A body whose own folder is below `parent`.
    pub async fn start_in(parent: &Path) -> Self {
        Self::build(parent, None, Reached::Nothing, None).await
    }

    /// A body that also has the connection `notes` to the suite's own tool server.
    pub async fn start_with_tools() -> Self {
        Self::build(&std::env::temp_dir(), None, Reached::ToolServer, None).await
    }

    /// A body whose launcher, core or sandbox stops the first time it comes to `point`, and is then killed and
    /// started again. It takes that program built with the feature `stop-points`.
    pub async fn start_stopping_at(program: &str, point: &str) -> Self {
        let stop = Some((program, point));
        Self::build(&std::env::temp_dir(), stop, Reached::Nothing, None).await
    }

    /// A body whose computer is `far`.
    pub async fn start_on(far: Far) -> Self {
        let mut body = Self::build(&std::env::temp_dir(), None, Reached::Far(far), None).await;
        // A brain that is asked before the computer is there answers without it.
        body.read_until(|data| matches!(data, Data::Unit(unit) if unit.unit == "shell/shell"))
            .await;
        body
    }

    async fn build(
        parent: &Path,
        stop_at: Option<(&str, &str)>,
        reached: Reached,
        keep: Option<Duration>,
    ) -> Self {
        let folder = tempfile::tempdir_in(parent).unwrap();
        // A part of a far computer may keep nothing in a folder that is in memory, as /tmp may be.
        let work = match reached {
            Reached::Far(_) => tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")),
            Reached::Nothing | Reached::ToolServer => tempfile::tempdir(),
        };
        let work = work.unwrap();
        let body = folder.path().join("body");
        fs::DirBuilder::new().mode(0o700).create(&body).unwrap();
        fs::write(folder.path().join("key"), "not-a-key\n").unwrap();
        // The token that the server of a far computer takes.
        let token = match reached {
            Reached::Far(far) => far.token,
            Reached::Nothing | Reached::ToolServer => "none",
        };
        fs::write(folder.path().join("far-key"), format!("{token}\n")).unwrap();

        let reach = tempfile::tempdir().unwrap();
        // Readable by the container's user.
        fs::set_permissions(reach.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let fake = FakeModel::start("not-a-key").await.unwrap();
        let forwarder = Forwarder::start(reach.path());
        let ip = forwarder.address();
        let socket = reach.path().join("socket");
        secured(&socket, &ip, fake.address().to_owned());
        let model = format!("{ip}:8443");
        let server = matches!(reached, Reached::ToolServer).then(|| {
            let server = adam_conformance_link::server::serve().unwrap();
            secured(&reach.path().join("tools"), TOOL_HOST, server.to_string());
            format!("{TOOL_HOST}:8444")
        });
        let far = match reached {
            Reached::Far(far) => {
                let (server, address) = start_far(far, work.path());
                secured(&reach.path().join("far"), FAR_HOST, address);
                Some((far, server, format!("{FAR_HOST}:8445")))
            }
            Reached::Nothing | Reached::ToolServer => None,
        };

        let (server_of_far, far_at) = far
            .map(|(far, server, address)| ((far.part, server), (far, address)))
            .unzip();

        // The launcher finds its sluice beside itself.
        let sluice = std::env::var("ADAM_SLUICE").expect("ADAM_SLUICE is the path of a sluice");
        let bin = folder.path().join("bin");
        fs::create_dir(&bin).unwrap();
        fs::copy(programs().join("adam-launcher"), bin.join("adam-launcher")).unwrap();
        if matches!(reached, Reached::Nothing) {
            fs::copy(sluice, bin.join("sluice")).unwrap();
        } else {
            // A secret is for a name and for no address.
            let mut hosts = fs::read_to_string("/etc/hosts").unwrap();
            writeln!(hosts, "\n{ip} {TOOL_HOST} {FAR_HOST}").unwrap();
            name_for_sluice(&bin, &sluice, &hosts);
        }

        if let Some((program, point)) = stop_at {
            // The sandbox sees no folder of the body: it reads in the one that it writes in.
            let stops = match program {
                "sandbox" => work.path().to_owned(),
                _ => body.join("stop").join(program),
            };
            fs::create_dir_all(&stops).unwrap();
            fs::write(stops.join("stop-at"), format!("{point} 1\n")).unwrap();
        }
        if let Some(keep) = keep {
            fs::write(folder.path().join("keep-for"), keep.as_secs().to_string()).unwrap();
        }
        let launcher = start_launcher(folder.path()).await;
        let core = start_core(&body);
        // Connects at the first call, which waits until the core serves it.
        let client = client_of(&body);
        let mut this = Self {
            client,
            fake,
            core,
            launcher,
            _forwarder: forwarder,
            folder,
            work,
            _reach: reach,
            far: server_of_far,
            deaths: 0,
        };
        let mut spec = spec(
            this.work.path(),
            &model,
            server.as_deref(),
            far_at
                .as_ref()
                .map(|(far, address)| (*far, address.as_str())),
        );
        spec.events = keep.map(|keep| EventLimits {
            max_bytes: 0,
            max_age_ms: u64::try_from(keep.as_millis()).unwrap(),
        });
        let spec = spec.encode_to_vec();
        this.configure(spec, 0).await;
        this
    }

    /// Whether the launcher, the core or the sandbox is at its stop point.
    fn is_held(&self) -> bool {
        is_stopped(&self.launcher) || is_stopped(&self.core) || self.held_sandbox().is_some()
    }

    /// The sandbox that is at its stop point.
    fn held_sandbox(&self) -> Option<i32> {
        if !self.work.path().join("stop-at").exists() {
            return None;
        }
        let parts = below(self.launcher.0.id()).into_iter();
        let mut sandboxes = parts.filter(|(_, name)| name == "adam-sandbox");
        sandboxes.find_map(|(id, _)| is_in_state_t(id.cast_unsigned()).then_some(id))
    }

    /// Kills the one that has stopped, if one has, and starts what ended again.
    pub async fn revive(&mut self) {
        if !self.is_held() {
            return;
        }
        let stops = self.folder.path().join("body/stop");
        if is_stopped(&self.launcher) {
            fs::remove_file(stops.join("launcher/stop-at")).unwrap();
            self.deaths += 1;
            self.kill_launcher().await;
        } else if is_stopped(&self.core) {
            fs::remove_file(stops.join("core/stop-at")).unwrap();
            self.deaths += 1;
            self.kill_core().await;
        } else if let Some(id) = self.held_sandbox() {
            fs::remove_file(self.work.path().join("stop-at")).unwrap();
            self.deaths += 1;
            let id = rustix::process::Pid::from_raw(id).unwrap();
            rustix::process::kill_process(id, rustix::process::Signal::KILL).unwrap();
        }
    }

    /// Calls the body until it answers, over a death of the launcher or the core.
    async fn ask<T, F>(
        &mut self,
        mut call: impl FnMut(BodyServiceClient<Channel>) -> F,
    ) -> Result<T, tonic::Status>
    where
        F: Future<Output = Result<T, tonic::Status>>,
    {
        let answering = async {
            loop {
                self.revive().await;
                let answer = call(self.client.clone());
                tokio::pin!(answer);
                loop {
                    tokio::select! {
                        answer = &mut answer => match answer {
                            Err(status) if is_gone(&status) => break,
                            answer => return answer,
                        },
                        () = tokio::time::sleep(Duration::from_millis(20)) => {
                            if self.is_held() {
                                break;
                            }
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let answered = tokio::time::timeout(Duration::from_secs(60), answering).await;
        answered.expect("the body does not answer")
    }

    /// Forgets the conversation under `key`, and gives the units that have yet to delete theirs.
    pub async fn forget(&mut self, key: &str) -> Vec<String> {
        let forget = ForgetRequest {
            key: key.to_owned(),
            brain: String::new(),
        };
        let since = tokio::time::Instant::now();
        loop {
            let (mut client, forget) = (self.client.clone(), forget.clone());
            let call = tokio::spawn(async move { client.forget(forget).await });
            // One at a stop point answers nothing until it is killed.
            while !call.is_finished() {
                self.revive().await;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            match call.await.unwrap() {
                Ok(answer) => return answer.into_inner().units_left,
                Err(status) => {
                    let lost = matches!(
                        status.code(),
                        tonic::Code::Cancelled | tonic::Code::Unavailable | tonic::Code::Unknown
                    );
                    assert!(
                        lost && since.elapsed() < Duration::from_secs(60),
                        "{status:?}"
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn configure(&mut self, spec: Vec<u8>, replaces: u64) {
        let configure = ConfigureRequest {
            spec: spec.into(),
            replaces,
        };
        let taken = self
            .ask(|mut client| {
                let configure = configure.clone();
                async move { client.configure(configure).await }
            })
            .await;
        // One that died after it took the spec says to the same call again that it has it.
        let had = |status: &tonic::Status| {
            self.deaths > 0 && status.code() == tonic::Code::FailedPrecondition
        };
        match taken {
            Err(status) if !had(&status) => panic!("{status:?}"),
            _ => {}
        }
    }

    /// Sends `signal` to the core.
    pub fn signal_core(&self, signal: rustix::process::Signal) {
        let pid = rustix::process::Pid::from_child(&self.core.0);
        rustix::process::kill_process(pid, signal).unwrap();
    }

    /// Cuts the connection between the core and the part that runs as `part`, and gives the words
    /// that were on their way to the part, which are lost with it.
    pub fn cut_link(&self, part: i32) -> Vec<adam_link::Word> {
        use rustix::process::{Pid, PidfdFlags, PidfdGetfdFlags};

        let core = Pid::from_child(&self.core.0);
        let pid = Pid::from_raw(part).unwrap();
        let handle = rustix::process::pidfd_open(pid, PidfdFlags::empty()).unwrap();
        let mut lost = Vec::new();
        let mut cut = 0;
        for entry in fs::read_dir(format!("/proc/{part}/fd")).unwrap().flatten() {
            let number = entry.file_name().to_str().unwrap().parse().unwrap();
            let flags = PidfdGetfdFlags::empty();
            let Ok(file) = rustix::process::pidfd_getfd(&handle, number, flags) else {
                continue;
            };
            // The core made the pair of each way to a part.
            let made_by = rustix::net::sockopt::socket_peercred(&file).map(|of| of.pid);
            if made_by != Ok(core) {
                continue;
            }
            let mut socket = UnixStream::from(file);
            socket.set_nonblocking(true).unwrap();
            while let Ok(word) = adam_core_linux::way::read_word(&mut socket, 1 << 20) {
                lost.push(word);
            }
            socket.shutdown(Shutdown::Both).unwrap();
            cut += 1;
        }
        assert_eq!(
            cut, 2,
            "the part has one socket for the words and one for the urgent ones"
        );
        lost
    }

    /// A body that keeps its events and its finished commands only for `keep`.
    pub async fn start_keeping(keep: Duration) -> Self {
        Self::build(&std::env::temp_dir(), None, Reached::Nothing, Some(keep)).await
    }

    /// Stops the launcher and the core in order, and starts them again.
    pub async fn restart(&mut self) {
        for one in [&mut self.core, &mut self.launcher] {
            let pid = rustix::process::Pid::from_child(&one.0);
            rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
            let since = tokio::time::Instant::now();
            while one.0.try_wait().unwrap().is_none() {
                assert!(
                    since.elapsed() < Duration::from_secs(60),
                    "it does not stop"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        self.launcher = start_launcher(self.folder.path()).await;
        let body = self.folder.path().join("body");
        self.core = start_core(&body);
        self.client = client_of(&body);
    }

    /// Every process of the body: its name, its resident memory in KiB and its open files.
    fn processes(&self) -> Vec<(String, u64, u64)> {
        let mut all = vec![self.core.0.id(), self.launcher.0.id()];
        for of in [self.launcher.0.id(), self.core.0.id()] {
            all.extend(below(of).into_iter().map(|(id, _)| id.cast_unsigned()));
        }
        all.sort_unstable();
        all.dedup();
        let one = |id: u32| {
            let folder = Path::new("/proc").join(id.to_string());
            let name = fs::read_to_string(folder.join("comm")).unwrap_or_default();
            let status = fs::read_to_string(folder.join("status")).unwrap_or_default();
            let resident = status.lines().find_map(|line| line.strip_prefix("VmRSS:"));
            let memory = resident
                .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
                .unwrap_or(0);
            let files = fs::read_dir(folder.join("fd")).map_or(0, |all| all.count() as u64);
            (name.trim().to_owned(), memory, files)
        };
        all.into_iter().map(one).collect()
    }

    /// The resident memory in KiB and the open files of all processes of the body.
    pub fn memory_and_files(&self) -> (u64, u64) {
        let all = self.processes().into_iter();
        all.fold((0, 0), |sum, one| (sum.0 + one.1, sum.1 + one.2))
    }

    /// What the body takes now, part by part, for who looks for what grows.
    pub fn report(&self) -> String {
        let mut report = String::new();
        let mut processes = self.processes();
        processes.sort();
        for (name, memory, files) in processes {
            let _ = writeln!(report, "process {name}: {memory} KiB, {files} files");
        }
        let body = self.folder.path().join("body");
        for place in [body.clone(), body.join("launcher")] {
            for entry in fs::read_dir(place).into_iter().flatten().flatten() {
                let path = entry.path();
                let name = path.strip_prefix(&body).unwrap().display();
                let length = entry.metadata().map_or(0, |found| found.len());
                let _ = writeln!(report, "disk {name}: {} taken, {length} long", takes(&path));
            }
        }
        if let Err(error) = tables(&body, &mut report) {
            let _ = writeln!(report, "the database cannot be read now: {error}");
        }
        report
    }

    /// The blocks and the inodes, in bytes, that `place` of the body's folder takes.
    pub fn disk(&self, place: &str) -> u64 {
        takes(&self.folder.path().join("body").join(place))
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

    /// How often the part of this name has begun with the core, and whether it is attached now.
    pub async fn attached(&mut self, part: &str) -> (u32, bool) {
        let status = self
            .ask(|mut client| async move { client.get_status(GetStatusRequest::default()).await })
            .await;
        let plugins = status.unwrap().into_inner().status.unwrap().plugins;
        let found = plugins.into_iter().find(|one| one.plugin == part);
        found.map_or((0, false), |one| (one.starts, one.running))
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
        let taken = self
            .ask(|mut client| {
                let say = say.clone();
                async move { client.say(say).await }
            })
            .await;
        taken.map(drop).map_err(|status| status.code())
    }

    /// The events from the first one on, up to the one that `is_last` says.
    pub async fn read_until(&mut self, is_last: impl FnMut(&Data) -> bool) -> Vec<Data> {
        self.read_on(&mut 0, is_last).await
    }

    /// The events past `after`, up to the one that `is_last` says. `after` is then at that one, so
    /// that who reads many times reads each once.
    pub async fn read_on(
        &mut self,
        after: &mut u64,
        mut is_last: impl FnMut(&Data) -> bool,
    ) -> Vec<Data> {
        let mut seen = Vec::new();
        let reading = async {
            loop {
                let request = ReadEventsRequest {
                    after: *after,
                    types: Vec::new(),
                };
                let opened = self.ask(|mut client| {
                    let request = request.clone();
                    async move { client.read_events(request).await }
                });
                let mut events = opened.await.unwrap().into_inner();
                // A stream that ends goes on with a new one, from where it was.
                loop {
                    let next = tokio::select! {
                        next = events.message() => next,
                        () = tokio::time::sleep(Duration::from_millis(20)) => {
                            if self.is_held() {
                                break;
                            }
                            continue;
                        }
                    };
                    let Ok(Some(next)) = next else { break };
                    let event = match next.message {
                        Some(Read::Event(event)) => event,
                        Some(Read::Expired(expired)) => {
                            *after = expired.after;
                            continue;
                        }
                        None => panic!("{next:?}"),
                    };
                    println!("event: {:?}", event.data);
                    *after = event.id;
                    let data = event.data.unwrap();
                    let last = is_last(&data);
                    seen.push(data);
                    if last {
                        return;
                    }
                }
                self.revive().await;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let read = tokio::time::timeout(Duration::from_secs(90), reading).await;
        read.unwrap_or_else(|_| {
            logs(&self.folder.path().join("body"));
            panic!("not there after {} asks of the model", self.fake.requests());
        });
        seen
    }

    /// `kill -9` of the core, which is then started again.
    pub async fn kill_core(&mut self) {
        let body = self.folder.path().join("body");
        self.core.0.kill().unwrap();
        self.core.0.wait().unwrap();
        self.core = start_core(&body);
        self.client = client_of(&body);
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
        self.client = client_of(&body);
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

    /// `kill -9` of all of the body at once: the launcher, the core, every part and every command.
    /// The launcher and the core are then started again.
    pub async fn kill_all(&mut self) {
        use rustix::process::{Pid, Signal, kill_process};
        let launcher = Pid::from_child(&self.launcher.0);
        let core = Pid::from_child(&self.core.0);
        // Neither starts anything while the others are looked for.
        for one in [launcher, core] {
            kill_process(one, Signal::STOP).unwrap();
        }
        let below = below(self.launcher.0.id());
        for one in [launcher, core] {
            kill_process(one, Signal::KILL).unwrap();
        }
        for (id, _) in &below {
            // One may have ended with the process above it.
            let _ = kill_process(Pid::from_raw(*id).unwrap(), Signal::KILL);
        }
        self.launcher.0.wait().unwrap();
        self.core.0.wait().unwrap();
        self.launcher = start_launcher(self.folder.path()).await;
        let body = self.folder.path().join("body");
        self.core = start_core(&body);
        self.client = client_of(&body);
    }

    /// The process of the part that runs the program `name`, if one does.
    pub fn part(&self, name: &str) -> Option<i32> {
        let running = below(self.launcher.0.id()).into_iter();
        let mut parts = running.filter(|(_, it)| it == name);
        parts.next().map(|(id, _)| id)
    }

    /// Says `said` to a body that `start_stopping_at("launcher", "box-name.after")` gave, and holds
    /// the supervisor of its command before the start mark. Gives the record of that box.
    pub async fn hold_before_start(&mut self, said: &str) -> Record {
        self.say("first", said).await;
        // Not by `revive`, which would kill the launcher.
        until("the launcher at its point", || is_stopped(&self.launcher)).await;
        let body = self.folder.path().join("body");
        // The parts have boxes too, each with a supervisor. The command's has none yet.
        let boxes = fs::read_dir(body.join("launcher/boxes")).unwrap();
        let mut waiting = boxes
            .flatten()
            .map(|of| of.path().join("1"))
            .filter(|folder| folder.is_dir())
            .filter(|folder| {
                let record = Record::at(folder.clone());
                record.supervisor().unwrap().is_none()
                    && record.state().unwrap().status == Status::Waiting
            });
        let folder = waiting.next().expect("the box of the command");
        assert!(waiting.next().is_none(), "two boxes wait for a supervisor");
        fs::write(folder.join("stop-at"), "supervisor-start-mark.before 1\n").unwrap();
        fs::remove_file(body.join("stop/launcher/stop-at")).unwrap();
        let launcher = rustix::process::Pid::from_child(&self.launcher.0);
        rustix::process::kill_process(launcher, rustix::process::Signal::CONT).unwrap();
        until("the supervisor at its point", || {
            folder.join("stopped-at").exists()
        })
        .await;
        Record::at(folder)
    }

    /// Waits until no brain has a task and no action is open.
    pub async fn idle(&mut self) {
        let mut last = None;
        let waiting = async {
            loop {
                let answer = self.ask(|mut client| async move {
                    client.get_status(GetStatusRequest::default()).await
                });
                let status = answer.await.unwrap().into_inner().status.unwrap();
                if status.idle {
                    return;
                }
                last = Some(status);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(60), waiting).await;
        assert!(
            waited.is_ok(),
            "the body is not idle within a minute: {last:?}"
        );
    }

    pub async fn cancel(&mut self, key: &str) {
        let cancel = CancelRequest {
            key: key.to_owned(),
            brain: String::new(),
        };
        let answer = self
            .ask(|mut client| {
                let cancel = cancel.clone();
                async move { client.cancel(cancel).await }
            })
            .await;
        answer.unwrap();
    }

    /// Halts the body and gives the number of the halt.
    pub async fn halt(&mut self) -> u64 {
        let halt = HaltRequest {
            reason: "a test".to_owned(),
        };
        let answer = self
            .ask(|mut client| {
                let halt = halt.clone();
                async move { client.halt(halt).await }
            })
            .await;
        answer.unwrap().into_inner().number
    }

    pub async fn resume(&mut self, number: u64) {
        let resume = ResumeRequest { number };
        let answer = self
            .ask(|mut client| async move { client.resume(resume).await })
            .await;
        answer.unwrap();
    }

    /// Takes every part out of the spec and waits until they are gone. The parts are ended before the launcher is:
    /// one that is left takes up with the next launcher.
    pub async fn end(mut self) -> u32 {
        self.revive().await;
        let launcher = self.launcher.0.id();
        let names = || {
            below(launcher)
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
        };
        // A launcher that came anew takes a moment to start them.
        let computer = self.far.as_ref().map_or("adam-sandbox", |(part, _)| part);
        let parts = ["adam-host", computer, "adam-brain-llm"];
        let all = async {
            while !parts
                .iter()
                .all(|part| names().iter().any(|name| name == part))
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(30), all).await;
        waited.unwrap_or_else(|_| panic!("not all parts run: {:?}", names()));
        let nothing = Spec {
            name: "demo".to_owned(),
            ..Spec::default()
        };
        self.configure(nothing.encode_to_vec(), 1).await;
        // The launcher may have come to its stop point, and then the parts end after it is back.
        let launcher = self.launcher.0.id();
        let names = || {
            below(launcher)
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
        };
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
        self.deaths
    }
}

/// Puts a sluice in `bin` that finds the names of `hosts`, in a mount namespace of its own. It is
/// this user again after the mount, and no other program sees the file.
fn name_for_sluice(bin: &Path, sluice: &str, hosts: &str) {
    let real = bin.join("sluice.real");
    fs::copy(sluice, &real).unwrap();
    let file = bin.join("hosts");
    fs::write(&file, hosts).unwrap();
    let owner = fs::metadata(&file).unwrap();
    let script = format!(
        r#"#!/bin/sh
exec unshare --user --map-root-user --mount sh -c \
    'mount --bind "$0" /etc/hosts && exec unshare --user --map-user={} --map-group={} "$@"' \
    '{}' '{}' "$@"
"#,
        owner.uid(),
        owner.gid(),
        file.display(),
        real.display(),
    );
    fs::write(bin.join("sluice"), script).unwrap();
    fs::set_permissions(bin.join("sluice"), fs::Permissions::from_mode(0o700)).unwrap();
}

async fn start_launcher(folder: &Path) -> Process {
    let keep = fs::read_to_string(folder.join("keep-for")).ok();
    let keep = keep.map_or_else(String::new, |seconds| format!("--keep-for {seconds} "));
    let launch = format!(
        "exec \"$0\" --dir \"$1\" {keep}--key model=3 --key notes=4 --key far=5 3<\"$2\" 4<\"$2\" 5<\"$3\""
    );
    let launcher = Command::new("sh")
        .args(["-c", &launch])
        .arg(folder.join("bin/adam-launcher"))
        .arg(folder.join("body"))
        .arg(folder.join("key"))
        .arg(folder.join("far-key"))
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let launcher = Process(launcher);
    // One that was killed leaves its socket file, so the file says nothing.
    let socket = folder.join("body/launcher.sock");
    let waiting = async {
        // One at a stop point may have no socket yet, and who waits for it kills it.
        while UnixStream::connect(&socket).is_err() && !is_stopped(&launcher) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(20), waiting).await;
    waited.unwrap_or_else(|_| panic!("no {}", socket.display()));
    launcher
}
