//! The gateway with a real sluice, which `ADAM_SLUICE` names. Each test runs itself again in a network
//! of its own, with another one beside it that has the hosts: sluice leads nowhere on its own machine.
#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use std::cell::RefCell;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use adam_sluice::{
    Config, Door, Event, Gateway, Opening, RELEASE, Secret, SluiceError, Value, find,
};
use rustix::process::{Pid, Signal, kill_process};
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};

const PATIENCE: Duration = Duration::from_secs(30);
const PLACEHOLDER: &str = "placeholder-0123456789";
const VALUE: &str = "the-value-of-the-secret";
const HOST_ONE: &str = "one.test:80";
const HOST_TWO: &str = "two.test:80";
/// The name in the certificate of the host with TLS.
const HOST_TLS: &str = "example.com:443";

const ROLE: &str = "ADAM_TEST_ROLE";
const FOLDER: &str = "ADAM_TEST_FOLDER";

const SET_INSIDE: &str = r#"set -e
mount --make-rprivate /
printf '10.9.0.2 one.test\n10.9.0.3 two.test\n10.9.0.2 example.com\n' > "$DIR/hosts"
printf 'hosts: files\n' > "$DIR/nsswitch.conf"
mount --bind "$DIR/hosts" /etc/hosts
mount --bind "$DIR/nsswitch.conf" /etc/nsswitch.conf
ip link set lo up
ip link add in type veth peer name out netns "$OUTSIDE"
ip addr add 10.9.0.1/24 dev in
ip link set in up"#;

const SET_OUTSIDE: &str = r"set -e
ip link set lo up
ip addr add 10.9.0.2/24 dev out
ip addr add 10.9.0.3/24 dev out
ip link set out up";

/// The networks of a test, in the process that is inside them.
struct Networks {
    temporary: tempfile::TempDir,
    outside: Child,
}

impl Drop for Networks {
    fn drop(&mut self) {
        drop(self.outside.stdin.take());
        let _ = self.outside.wait();
    }
}

fn this_test(name: &str) -> Vec<String> {
    let program = std::env::current_exe().expect("this program");
    let program = program.to_str().expect("its path").to_owned();
    [&program, "--exact", name, "--nocapture"]
        .map(str::to_owned)
        .into()
}

fn script(content: &str, variables: &[(&str, &str)]) {
    let ran = Command::new("sh")
        .args(["-c", content])
        .envs(variables.iter().copied())
        .status()
        .expect("sh");
    assert!(ran.success(), "the network of the test");
}

/// Waits for a line with `mark`, which the test harness may share with words of its own.
fn await_mark(from: &mut impl BufRead, mark: &str) {
    let mut line = String::new();
    while !line.contains(mark) {
        line.clear();
        assert!(from.read_line(&mut line).expect("a line") > 0, "no {mark}");
    }
}

/// The networks for the test `name`, or `None` in the processes that only stand around it.
fn networks(name: &str) -> Option<Networks> {
    match std::env::var(ROLE).as_deref() {
        Ok("inside") => {}
        Ok("outside") => {
            be_outside();
            return None;
        }
        _ => {
            let ran = Command::new("unshare")
                .args(["-Urnm", "--"])
                .args(this_test(name))
                .env(ROLE, "inside")
                .output()
                .expect("unshare");
            let said = String::from_utf8_lossy(&ran.stdout);
            assert!(
                ran.status.success() && said.contains("1 passed"),
                "{said}{}",
                String::from_utf8_lossy(&ran.stderr)
            );
            return None;
        }
    }
    let temporary = tempfile::tempdir().expect("a folder");
    let folder = temporary.path().to_str().expect("its path").to_owned();
    let certified =
        rcgen::generate_simple_self_signed(vec!["example.com".to_owned()]).expect("a certificate");
    fs::write(temporary.path().join("roots.pem"), certified.cert.pem()).expect("the certificate");
    fs::write(
        temporary.path().join("key.pem"),
        certified.signing_key.serialize_pem(),
    )
    .expect("the key");
    let mut outside = Command::new("unshare")
        .args(["-n", "--"])
        .args(this_test(name))
        .env(ROLE, "outside")
        .env(FOLDER, &folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("unshare");
    let mut said = BufReader::new(outside.stdout.take().expect("its output"));
    await_mark(&mut said, "@in");
    let number = outside.id().to_string();
    script(SET_INSIDE, &[("DIR", &folder), ("OUTSIDE", &number)]);
    let told = outside.stdin.as_mut().expect("its input");
    told.write_all(b"linked\n").expect("told");
    await_mark(&mut said, "@ready");
    // Read to its end, so that it never waits for a full pipe.
    std::thread::spawn(move || io::copy(&mut said, &mut io::sink()));
    Some(Networks { temporary, outside })
}

fn tls_server(folder: &Path) -> Arc<ServerConfig> {
    let certificate =
        CertificateDer::from_pem_file(folder.join("roots.pem")).expect("the certificate");
    let key = PrivateKeyDer::from_pem_file(folder.join("key.pem")).expect("the key");
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("a server");
    Arc::new(config)
}

/// Reads the head of a request, and answers with the value of its header `Authorization`.
fn answer(stream: &mut (impl Read + Write)) -> io::Result<()> {
    let mut reader = BufReader::new(stream);
    loop {
        let mut said = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("authorization")
            {
                value.trim().clone_into(&mut said);
            }
        }
        let stream = reader.get_mut();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{said}",
            said.len()
        )?;
        stream.flush()?;
    }
}

/// Serves the hosts until its input ends.
fn be_outside() {
    println!("@in");
    await_mark(&mut io::stdin().lock(), "linked");
    script(SET_OUTSIDE, &[]);
    let folder = PathBuf::from(std::env::var_os(FOLDER).expect("the folder"));
    let tls = tls_server(&folder);
    for address in ["10.9.0.2:80", "10.9.0.3:80", "10.9.0.2:443"] {
        let listener = TcpListener::bind(address).expect("the address");
        let tls = address.ends_with(":443").then(|| Arc::clone(&tls));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.expect("a connection");
                let tls = tls.clone();
                std::thread::spawn(move || match tls {
                    Some(config) => {
                        let connection = ServerConnection::new(config).expect("a connection");
                        answer(&mut StreamOwned::new(connection, stream))
                    }
                    None => answer(&mut stream),
                });
            }
        });
    }
    println!("@ready");
    let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
}

/// A gateway over a sluice that trusts the host's certificate and writes its number to a file.
struct Fixture {
    networks: Networks,
    gateway: Gateway,
    events: RefCell<Vec<Event>>,
}

fn write_program(path: &Path, content: &str) {
    // A program that runs cannot be written, but its place can be taken.
    let new = path.with_extension("new");
    fs::write(&new, content).expect("the program");
    fs::set_permissions(&new, fs::Permissions::from_mode(0o700)).expect("its mode");
    fs::rename(new, path).expect("the program in its place");
}

impl Fixture {
    fn new(networks: Networks) -> Self {
        let real = std::env::var("ADAM_SLUICE").expect("ADAM_SLUICE is the path of a sluice");
        let folder = networks.temporary.path();
        let shown = folder.display();
        write_program(
            &folder.join("sluice"),
            &format!(
                "#!/bin/sh\necho $$ >> {shown}/pids\nSSL_CERT_FILE={shown}/roots.pem exec {real} \"$@\"\n"
            ),
        );
        let gateway = Self::open(folder);
        Self {
            networks,
            gateway,
            events: RefCell::default(),
        }
    }

    fn open(folder: &Path) -> Gateway {
        Gateway::new(Config {
            program: folder.join("sluice"),
            folder: folder.join("s"),
            every: Some(Duration::from_millis(100)),
        })
        .expect("a gateway")
    }

    fn folder(&self) -> &Path {
        self.networks.temporary.path()
    }

    async fn try_serve(
        &self,
        doors: &[Door],
    ) -> Result<std::collections::BTreeMap<String, Opening>, SluiceError> {
        self.gateway
            .serve(doors, &mut |event| self.events.borrow_mut().push(event))
            .await
    }

    async fn serve(&self, doors: &[Door]) -> std::collections::BTreeMap<String, Opening> {
        self.try_serve(doors).await.expect("served")
    }

    /// Runs `work` while the gateway watches its sluice.
    async fn watched<T>(&self, work: impl Future<Output = T>) -> T {
        let mut report = |event| self.events.borrow_mut().push(event);
        tokio::select! {
            () = self.gateway.watch(std::future::pending(), &mut report) => panic!("the watch ended"),
            done = work => done,
        }
    }

    /// The numbers of all sluices that were started.
    fn pids(&self) -> Vec<i32> {
        fs::read_to_string(self.folder().join("pids"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.parse().expect("a number"))
            .collect()
    }

    fn signal(&self, signal: Signal) {
        let first = *self.pids().first().expect("a sluice");
        kill_process(Pid::from_raw(first).expect("its number"), signal).expect("signalled");
    }

    /// Ends the sluice and looks that none is left.
    async fn end(self) {
        self.serve(&[]).await;
        for pid in self.pids() {
            // One that ended and nobody waited for is a zombie.
            eventually(async || {
                fs::read_to_string(format!("/proc/{pid}/stat"))
                    .map_or(true, |stat| stat.contains(") Z "))
            })
            .await;
        }
    }
}

async fn eventually(mut holds: impl AsyncFnMut() -> bool) {
    let until = Instant::now() + PATIENCE;
    while !holds().await {
        assert!(Instant::now() < until, "it did not come to hold");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Asks a door for a connection and returns it with the status of the answer.
fn tunnel(opening: &Opening, to: &str) -> io::Result<(UnixStream, u16)> {
    let mut stream = UnixStream::connect(opening.folder.join(opening.socket))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    write!(stream, "CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n\r\n")?;
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        head.extend_from_slice(&byte);
    }
    let head = String::from_utf8_lossy(&head);
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok());
    Ok((stream, status.unwrap_or(0)))
}

fn status(opening: &Opening, to: &str) -> u16 {
    tunnel(opening, to).map_or(0, |(_, status)| status)
}

/// Sends a request with this `Authorization` and returns the body of the answer.
fn ask(stream: &mut (impl Read + Write), authorization: &str) -> io::Result<String> {
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: example.com\r\nAuthorization: {authorization}\r\n\r\n"
    )?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().map_err(io::Error::other)?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Sends the placeholder over TLS through a door, trusting `roots`.
fn ask_over_tls(opening: &Opening, roots: &[u8]) -> io::Result<String> {
    let mut trusted = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(roots) {
        let certificate = certificate.map_err(io::Error::other)?;
        trusted.add(certificate).map_err(io::Error::other)?;
    }
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(trusted)
        .with_no_client_auth();
    let name = "example.com".try_into().map_err(io::Error::other)?;
    let connection = ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
    let (stream, status) = tunnel(opening, HOST_TLS)?;
    if status != 200 {
        return Err(io::Error::other(format!("status {status}")));
    }
    ask(
        &mut StreamOwned::new(connection, stream),
        &format!("Bearer {PLACEHOLDER}"),
    )
}

fn door(name: &str, hosts: &[&str], private: &[&str]) -> Door {
    let owned = |list: &[&str]| list.iter().map(|&host| host.to_owned()).collect();
    Door {
        box_name: name.to_owned(),
        hosts: owned(hosts),
        private_hosts: owned(private),
        secrets: Vec::new(),
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
}

#[test]
fn a_door_leads_to_its_own_hosts_alone() {
    let Some(networks) = networks("a_door_leads_to_its_own_hosts_alone") else {
        return;
    };
    runtime().block_on(async {
        let fixture = Fixture::new(networks);
        let one = door("one", &[HOST_ONE], &[HOST_ONE]);
        let two = door("two", &[HOST_TWO], &[HOST_TWO]);
        let doors = fixture.serve(&[one.clone(), two]).await;
        let (one_at, two_at) = (&doors["one"], &doors["two"]);
        assert_ne!(one_at.folder, two_at.folder);
        assert_eq!(status(one_at, HOST_ONE), 200);
        assert_eq!(status(two_at, HOST_TWO), 200);
        assert_ne!(status(one_at, HOST_TWO), 200);
        assert_ne!(status(two_at, HOST_ONE), 200);
        for opening in doors.values() {
            let entries = fs::read_dir(&opening.folder).expect("the folder").count();
            assert_eq!(entries, 1, "a box sees its socket and nothing else");
        }

        // A connection of a box outlives a change of the table for another one.
        let (mut held, answered) = tunnel(one_at, HOST_ONE).expect("a connection");
        assert_eq!(answered, 200);
        let again = fixture.serve(&[one]).await;
        assert_eq!(&again["one"], one_at);
        assert!(!two_at.folder.exists());
        assert_eq!(ask(&mut held, "still").expect("an answer"), "still");
        fixture.end().await;
    });
}

#[test]
fn a_private_address_is_open_only_to_a_host_said_to_be_there() {
    let Some(networks) = networks("a_private_address_is_open_only_to_a_host_said_to_be_there")
    else {
        return;
    };
    runtime().block_on(async {
        let fixture = Fixture::new(networks);
        // Both names lead to a private address, as that of a public service does when who holds its
        // DNS wants it to.
        let doors = fixture
            .serve(&[
                door("public", &[HOST_ONE, "*.test:80"], &[]),
                door("one of two", &[HOST_ONE, HOST_TWO], &[HOST_TWO]),
            ])
            .await;
        assert_ne!(status(&doors["public"], HOST_ONE), 200);
        assert_ne!(status(&doors["public"], HOST_TWO), 200);
        assert_ne!(status(&doors["one of two"], HOST_ONE), 200);
        assert_eq!(status(&doors["one of two"], HOST_TWO), 200);

        // The mark can be taken back.
        let doors = fixture
            .serve(&[door("one of two", &[HOST_ONE, HOST_TWO], &[])])
            .await;
        assert_ne!(status(&doors["one of two"], HOST_TWO), 200);
        fixture.end().await;
    });
}

fn files_under(folder: &Path, each: &mut dyn FnMut(&Path)) {
    for entry in fs::read_dir(folder).expect("a folder") {
        let entry = entry.expect("an entry");
        let kind = entry.file_type().expect("its kind");
        if kind.is_dir() {
            files_under(&entry.path(), each);
        } else if kind.is_file() {
            each(&entry.path());
        }
    }
}

#[test]
fn a_secret_is_put_in_outside_the_box() {
    let Some(networks) = networks("a_secret_is_put_in_outside_the_box") else {
        return;
    };
    runtime().block_on(async {
        let fixture = Fixture::new(networks);
        let mut one = door("one", &[HOST_TLS], &[HOST_TLS]);
        one.secrets.push(Secret {
            name: "token".to_owned(),
            hosts: vec![HOST_TLS.to_owned()],
            placeholder: PLACEHOLDER.to_owned(),
            value: Value::new(VALUE.into()),
        });
        let two = door("two", &[HOST_TLS], &[HOST_TLS]);
        assert!(
            !format!("{one:?}").contains(VALUE),
            "the value in a debug output"
        );
        let doors = fixture.serve(&[one.clone(), two]).await;
        let ca = &doors["one"].ca;
        assert!(!String::from_utf8_lossy(ca).contains("PRIVATE"));
        assert!(doors["two"].ca.is_empty());

        let got = ask_over_tls(&doors["one"], ca).expect("an answer");
        assert_eq!(got, format!("Bearer {VALUE}"));
        // The box beside it has the same host and the placeholder, and not the secret.
        let direct = fs::read(fixture.folder().join("roots.pem")).expect("the certificate");
        let got = ask_over_tls(&doors["two"], &direct).expect("an answer");
        assert_eq!(got, format!("Bearer {PLACEHOLDER}"));

        // A value that cannot be sealed is said by the secret's name alone.
        let mut broken = one;
        for secret in &mut broken.secrets {
            secret.value = Value::new(format!("{VALUE}\n").into());
        }
        let refused = fixture.try_serve(&[broken]).await.expect_err("refused");
        let said = format!("{refused} {refused:?}");
        assert!(said.contains("token") && !said.contains(VALUE), "{said}");

        // No file of sluice or of the gateway holds the value.
        files_under(fixture.folder(), &mut |path| {
            let content = fs::read(path).expect("a file");
            let found = content
                .windows(VALUE.len())
                .any(|window| window == VALUE.as_bytes());
            assert!(!found, "{}", path.display());
        });
        fixture.end().await;
    });
}

#[test]
fn sluice_is_started_again() {
    let Some(networks) = networks("sluice_is_started_again") else {
        return;
    };
    runtime().block_on(async {
        let fixture = Fixture::new(networks);
        let doors = fixture
            .serve(&[door("one", &[HOST_ONE], &[HOST_ONE])])
            .await;
        let opening = doors["one"].clone();
        assert_eq!(status(&opening, HOST_ONE), 200);
        fixture
            .watched(async {
                // When it ended, and when it hangs.
                for signal in [Signal::KILL, Signal::STOP] {
                    let before = fixture.pids().len();
                    let last = *fixture.pids().last().expect("a sluice");
                    kill_process(Pid::from_raw(last).expect("its number"), signal)
                        .expect("signalled");
                    eventually(async || {
                        fixture.pids().len() > before && status(&opening, HOST_ONE) == 200
                    })
                    .await;
                }
            })
            .await;
        fixture.end().await;
    });
}

#[test]
fn it_rests_when_sluice_ended_and_no_box_needs_it() {
    let Some(networks) = networks("it_rests_when_sluice_ended_and_no_box_needs_it") else {
        return;
    };
    runtime().block_on(async {
        let fixture = Fixture::new(networks);
        let refused = fixture.try_serve(&[door("one", &["no host"], &[])]).await;
        assert!(
            matches!(refused, Err(SluiceError::Refused { .. })),
            "{refused:?}"
        );
        fixture.signal(Signal::KILL);
        let unneeded = || {
            let events = fixture.events.borrow();
            let found = events.iter().filter_map(|event| match event {
                Event::GoneUnneeded(why) => Some(why.clone()),
                _ => None,
            });
            found.collect::<Vec<_>>()
        };
        fixture
            .watched(async {
                eventually(async || !unneeded().is_empty()).await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            })
            .await;
        let said = unneeded();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said.iter().all(|why| why.contains("signal: 9")), "{said:?}");
        assert_eq!(fixture.pids().len(), 1);
        let doors = fixture
            .serve(&[door("one", &[HOST_ONE], &[HOST_ONE])])
            .await;
        assert_eq!(status(&doors["one"], HOST_ONE), 200);
        fixture.end().await;
    });
}

#[test]
fn it_waits_longer_for_a_sluice_that_does_not_stay() {
    let Some(networks) = networks("it_waits_longer_for_a_sluice_that_does_not_stay") else {
        return;
    };
    runtime().block_on(async {
        let fixture = Fixture::new(networks);
        let doors = fixture
            .serve(&[door("one", &[HOST_ONE], &[HOST_ONE])])
            .await;
        let opening = doors["one"].clone();
        let program = fixture.folder().join("sluice");
        let real = fs::read_to_string(&program).expect("the program");
        let pids = fixture.folder().join("pids");
        write_program(
            &program,
            &format!(
                "#!/bin/sh\necho $$ >> {}\necho the disk is broken >&2; exit 7\n",
                pids.display()
            ),
        );
        fixture.signal(Signal::KILL);
        let killed = Instant::now();
        // Each failed try says how long the next one waits. Four are awaited, however long they take.
        let tries = || {
            let events = fixture.events.borrow();
            let found = events.iter().filter_map(|event| match event {
                Event::NoWay { error, next_try } => Some((error.to_string(), *next_try)),
                _ => None,
            });
            found.collect::<Vec<_>>()
        };
        fixture
            .watched(async {
                eventually(async || tries().len() >= 4).await;
                let tries = tries();
                let pauses: Vec<u128> = tries
                    .iter()
                    .take(4)
                    .map(|(_, pause)| pause.as_millis())
                    .collect();
                assert_eq!(pauses, [100, 200, 400, 800]);
                assert!(killed.elapsed() >= Duration::from_millis(700));
                let (error, _) = tries.first().expect("a try");
                assert!(error.contains("exit status: 7"), "{error}");
                assert!(error.contains("the disk is broken"), "{error}");
                let started_again = fixture.events.borrow().iter().any(
                    |event| matches!(event, Event::StartedAgain(why) if why.contains("signal: 9")),
                );
                assert!(started_again);
                write_program(&program, &real);
                eventually(async || status(&opening, HOST_ONE) == 200).await;
            })
            .await;
        fixture.end().await;
    });
}

/// A sluice that says its version and does nothing else.
fn be_a_release(version: &str) {
    let arguments = std::env::var("ADAM_TEST_ARGUMENTS").expect("the arguments");
    let words: Vec<&str> = arguments.split(' ').collect();
    let after = |flag: &str| {
        let at = words
            .iter()
            .position(|&word| word == flag)
            .expect("the flag");
        (*words.get(at + 1).expect("its value")).to_owned()
    };
    let control = after("--control");
    let _ = fs::remove_file(&control);
    let listener = UnixListener::bind(control).expect("the socket");
    let health = format!(
        r#"{{"version":"{version}","instance":"{}"}}"#,
        after("--instance")
    );
    for stream in listener.incoming() {
        let mut stream = stream.expect("a connection");
        let mut head = [0; 1024];
        let read = stream.read(&mut head).expect("a request");
        let asked = String::from_utf8_lossy(head.get(..read).expect("the request"));
        let (status, body) = if asked.starts_with("GET /v1/health") {
            ("200 OK", health.as_str())
        } else {
            ("501 Not Implemented", r#"{"message":"it does nothing"}"#)
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
}

#[test]
fn a_sluice_that_is_too_old_is_refused() {
    const NAME: &str = "a_sluice_that_is_too_old_is_refused";
    if let Ok(version) = std::env::var("ADAM_TEST_VERSION") {
        be_a_release(&version);
    }
    let Some(networks) = networks(NAME) else {
        return;
    };
    runtime().block_on(async {
        let fixture = Fixture::new(networks);
        let me = this_test(NAME).join(" ");
        let says = |version: &str| {
            format!("ADAM_TEST_VERSION={version} ADAM_TEST_ARGUMENTS=\"$*\" exec {me}")
        };
        let no_flag = "echo 'flag provided but not defined: -replace' >&2; echo Usage: >&2; exit 2"
            .to_owned();
        for (program, old) in [
            (says("v0.1.0-dev.9"), true),
            (no_flag, true),
            (says("v0.1.0-dev.11"), false),
            (says("v0.2.0"), false),
            // One that is no release.
            (says("''"), false),
        ] {
            let pids = fixture.folder().join("pids");
            write_program(
                &fixture.folder().join("sluice"),
                &format!("#!/bin/sh\necho $$ >> {}\n{program}\n", pids.display()),
            );
            let refused = fixture
                .try_serve(&[door("one", &[HOST_ONE], &[])])
                .await
                .expect_err("it does nothing");
            if old {
                assert!(
                    matches!(refused, SluiceError::TooOld { .. }),
                    "{program}: {refused}"
                );
            } else {
                let past = matches!(refused, SluiceError::Refused { status: 501, .. });
                assert!(past, "it got past its version: {program}: {refused}");
            }
            fixture.serve(&[]).await;
        }
        fixture.end().await;
    });
}

#[test]
fn a_new_gateway_serves_the_same_doors() {
    let Some(networks) = networks("a_new_gateway_serves_the_same_doors") else {
        return;
    };
    runtime().block_on(async {
        let mut fixture = Fixture::new(networks);
        let one = [door("one", &[HOST_ONE], &[HOST_ONE])];
        let before = fixture.serve(&one).await["one"].clone();
        let folder = fixture.folder().to_owned();
        fixture.gateway = Fixture::open(&folder);
        assert_eq!(status(&before, HOST_ONE), 200, "while no launcher watches");
        assert_eq!(
            fixture.serve(&one).await["one"],
            before,
            "the box holds its folder"
        );
        assert_eq!(status(&before, HOST_ONE), 200);
        // The one of this release goes on, with the connections of the boxes.
        assert_eq!(fixture.pids().len(), 1);
        fixture.serve(&[]).await;
        assert!(!before.folder.exists());
        fixture.end().await;
    });
}

#[test]
fn a_gateway_makes_no_body() {
    let temporary = tempfile::tempdir().expect("a folder");
    let body = temporary.path().join("mistyped");
    let gateway = Gateway::new(Config {
        program: "/bin/false".into(),
        folder: body.join("sluice"),
        every: None,
    })
    .expect("a gateway");
    runtime().block_on(async {
        let mut quiet = |_| {};
        gateway.serve(&[], &mut quiet).await.expect("nothing to do");
        let refused = gateway
            .serve(&[door("one", &[HOST_ONE], &[])], &mut quiet)
            .await;
        assert!(
            matches!(&refused, Err(SluiceError::Io { error, .. }) if error.kind() == io::ErrorKind::NotFound),
            "{refused:?}"
        );
    });
    assert!(!body.exists());
    let long = temporary.path().join("a".repeat(100));
    let refused = Gateway::new(Config {
        program: "/bin/false".into(),
        folder: long,
        every: None,
    });
    assert!(matches!(refused, Err(SluiceError::TooLong { .. })));
}

#[test]
fn the_sluice_that_came_with_a_program_lies_beside_it() {
    let temporary = tempfile::tempdir().expect("a folder");
    let program = temporary.path().join("adam-launcher");
    let missing = find(&program).expect_err("none");
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    let sluice = temporary.path().join("sluice");
    fs::create_dir(&sluice).expect("a folder");
    assert!(find(&program).is_err(), "a folder is no program");
    fs::remove_dir(&sluice).expect("removed");
    fs::write(&sluice, "").expect("a file");
    assert_eq!(find(&program).expect("found"), sluice);
}

// The release that this crate speaks is the one that the tests run, as the Makefile names it.
#[test]
fn the_release_is_the_one_that_the_makefile_fetches() {
    let makefile = include_str!("../../../Makefile");
    let line = format!("\nSLUICE_VERSION := {RELEASE}\n");
    assert!(
        makefile.contains(&line),
        "the Makefile has another release of sluice than {RELEASE}"
    );
}
