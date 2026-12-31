//! A server of a test that a box reaches. A box's gateway leads to no address of the machine itself,
//! so the server is at that of a container on Docker's bridge, which carries the connections to a
//! Unix socket here (`tests/reach/forward`). It speaks TLS, with a certificate of the test's authority.

use std::fs;
use std::io;
use std::net::{IpAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rcgen::{CertificateParams, Issuer, KeyPair};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;

use crate::Error;
use crate::needs::Missing;

/// The folder with `ca.pem` and `ca.key`, an authority that this machine's own store of
/// certificates trusts, as the programs in a box do.
const CA: &str = "ADAM_BOT_CA";
/// The program of `tests/reach/forward`, built static.
const FORWARD: &str = "ADAM_TEST_FORWARD";
const PORT: u16 = 8443;

/// The name each server has too. sluice puts a secret into calls to a host with a name alone. Nothing
/// resolves it but the `hosts` of a body.
const NAME: &str = "server.test";

/// One server. Dropping it ends it.
#[derive(Debug)]
pub struct Server {
    ip: IpAddr,
    address: String,
    /// Dropped with the server, which ends its thread.
    _ended: oneshot::Sender<()>,
    _way: Way,
}

impl Server {
    /// Starts one that gives each connection to `serve`, before the client's first word of TLS.
    pub fn start<F>(
        serve: impl Fn(UnixStream, TlsAcceptor) -> F + Send + 'static,
    ) -> Result<Server, Missing>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut missing = Vec::new();
        let mut given = |variable: &str, what: &str, is_there: fn(&Path) -> bool| {
            let path = std::env::var_os(variable).map(PathBuf::from);
            let path = path.filter(|path| is_there(path));
            if path.is_none() {
                missing.push(format!("{what}: {variable} does not name it"));
            }
            path.unwrap_or_default()
        };
        let authority = given(
            CA,
            "the folder of an authority that this machine trusts, with ca.pem and ca.key",
            |folder| folder.join("ca.pem").is_file() && folder.join("ca.key").is_file(),
        );
        let forward = given(FORWARD, "the program of tests/reach/forward", Path::is_file);
        if !missing.is_empty() {
            return Err(Missing(missing));
        }
        Server::open(&authority, &forward, serve)
            .map_err(|error| Missing(vec![format!("a server that a box reaches: {error}")]))
    }

    fn open<F>(
        authority: &Path,
        forward: &Path,
        serve: impl Fn(UnixStream, TlsAcceptor) -> F + Send + 'static,
    ) -> Result<Server, Error>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut way = Way::folder()?;
        let socket = way.sockets.join(SOCKET);
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o666))?;
        let address = way.open(forward)?;
        let tls = certificate(authority, address)?;
        let (ended, end) = oneshot::channel();
        // The rows block the thread they run on.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::spawn(move || {
            runtime.block_on(async {
                let accept = async {
                    let listener = UnixListener::from_std(listener)?;
                    loop {
                        let (socket, _) = listener.accept().await?;
                        tokio::spawn(serve(socket, tls.clone()));
                    }
                };
                tokio::select! {
                    _ = end => {}
                    result = accept => {
                        let result: io::Result<()> = result;
                        if let Err(error) = result {
                            eprintln!("a server of a test ended: {error}");
                        }
                    }
                }
            });
        });
        let from = Instant::now();
        while let Err(error) = TcpStream::connect((address, PORT)) {
            if from.elapsed() > Duration::from_secs(30) {
                return Err(format!("the forwarder at {address}: {error}").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(Server {
            ip: address,
            address: format!("{address}:{PORT}"),
            _ended: ended,
            _way: way,
        })
    }

    /// The host and port to reach it at.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The same with a name in place of the address.
    pub fn named(&self) -> String {
        format!("{NAME}:{PORT}")
    }

    /// The content of an `/etc/hosts` with which that name leads here.
    pub fn hosts(&self) -> String {
        format!("127.0.0.1 localhost\n{} {NAME}\n", self.ip)
    }
}

/// The name of the socket in its folder.
const SOCKET: &str = "server";

/// The container that carries connections to the socket, and its image, which holds the forwarder
/// alone, so nothing is pulled.
#[derive(Debug)]
struct Way {
    sockets: PathBuf,
    image: Option<String>,
    container: Option<String>,
}

fn docker(arguments: &[&str], stdin: Stdio) -> Result<String, Error> {
    let output = Command::new("docker")
        .args(arguments)
        .stdin(stdin)
        .output()
        .map_err(|error| format!("docker: {error}"))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!("docker {}: {}", arguments[0], said.trim()).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

impl Way {
    fn folder() -> io::Result<Way> {
        let sockets = std::env::temp_dir().join(format!(
            "adam-server-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .map_or(0, |since| since.as_nanos())
                & 0xffff_ffff
        ));
        fs::create_dir(&sockets)?;
        // The container's user is nobody.
        fs::set_permissions(&sockets, fs::Permissions::from_mode(0o755))?;
        Ok(Way {
            sockets,
            image: None,
            container: None,
        })
    }

    /// Starts the container and gives its address.
    fn open(&mut self, forward: &Path) -> Result<IpAddr, Error> {
        let (folder, name) = (forward.parent(), forward.file_name());
        let (Some(folder), Some(name)) = (folder, name) else {
            return Err(format!("{} is no file", forward.display()).into());
        };
        let mut archive = Command::new("tar")
            .arg("--create")
            .arg("--directory")
            .arg(folder)
            .arg("--")
            .arg(name)
            .stdout(Stdio::piped())
            .spawn()?;
        let content = archive.stdout.take().ok_or("no archive")?;
        let image = docker(&["import", "-"], content.into());
        if !archive.wait()?.success() {
            return Err("no archive of the forwarder".into());
        }
        let image = self.image.insert(image?);
        let volume = format!("{}:/fakes:ro", self.sockets.display());
        let program = format!("/{}", name.to_string_lossy());
        let listen = format!(":{PORT}=/fakes/{SOCKET}");
        let container = docker(
            &[
                "run",
                "--detach",
                "--read-only",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges",
                "--user",
                "65534:65534",
                "--volume",
                &volume,
                image,
                &program,
                &listen,
            ],
            Stdio::null(),
        )?;
        let container = self.container.insert(container);
        let format = "{{.NetworkSettings.Networks.bridge.IPAddress}}";
        let address = docker(&["inspect", "--format", format, container], Stdio::null())?;
        Ok(address.parse()?)
    }
}

impl Drop for Way {
    fn drop(&mut self) {
        let container = self.container.iter().map(|one| ["rm", "--force", one]);
        let image = self.image.iter().map(|one| ["rmi", "--force", one]);
        for arguments in container.chain(image) {
            if let Err(error) = docker(&arguments, Stdio::null()) {
                eprintln!("left over: {error}");
            }
        }
        if let Err(error) = fs::remove_dir_all(&self.sockets) {
            eprintln!("left over: {}: {error}", self.sockets.display());
        }
    }
}

/// What serves as `address`, signed by the authority.
fn certificate(authority: &Path, address: IpAddr) -> Result<TlsAcceptor, Error> {
    let signer = KeyPair::from_pem(&fs::read_to_string(authority.join("ca.key"))?)?;
    let signed_by = fs::read_to_string(authority.join("ca.pem"))?;
    let issuer = Issuer::from_ca_cert_pem(&signed_by, signer)?;
    let key = KeyPair::generate()?;
    let signed = CertificateParams::new(vec![address.to_string(), NAME.to_owned()])?
        .signed_by(&key, &issuer)?;
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![signed.der().clone()],
            PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}
