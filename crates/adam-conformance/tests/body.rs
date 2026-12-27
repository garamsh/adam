//! A whole fake body: the core and the launcher in one process, and the three fake plugins that they
//! start. A host configures it, says a text and reads what came of it.

use std::error::Error;
use std::fs::File;
use std::io::pipe;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::body::v1alpha1::{
    Brain, ConfigureRequest, Connection, Plugin, ReadEventsRequest, Route, SayRequest, Spec,
    event::Data, plugin::Role, read_events_response,
};
use adam_contract::core::v1alpha1::Program;
use adam_contract::text::v1alpha1::Heard;
use command_fds::{CommandFdExt, FdMapping};
use hyper_util::rt::TokioIo;
use prost::Message;
use prost_types::value::Kind;
use rustix::io::FdFlags;
use rustix::process::{Pid, Signal, kill_process};
use sha2::{Digest, Sha256};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tonic::transport::{Channel, Endpoint, Uri};

const PROGRAM: &str = env!("CARGO_BIN_EXE_adam-conformance");
const LONGEST: Duration = Duration::from_secs(30);

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The folders of one test. They go with it.
struct Place(PathBuf);

impl Place {
    fn new() -> Result<Self> {
        let name = adam_conformance::boxes::random_text(8);
        let path = std::env::temp_dir().join(format!("adam-body-{name}"));
        std::fs::create_dir_all(path.join("body"))?;
        std::fs::create_dir(path.join("work"))?;
        Ok(Self(path.canonicalize()?))
    }

    fn work(&self) -> PathBuf {
        self.0.join("work")
    }

    fn start(&self) -> Result<Child> {
        let log = std::fs::File::create(self.0.join("log"))?;
        Ok(Command::new(PROGRAM)
            .args(["fake", "body", "--dir"])
            .arg(self.0.join("body"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()?)
    }

    async fn host(&self) -> Result<BodyServiceClient<Channel>> {
        let path = self.0.join("body/body.sock");
        while UnixStream::connect(&path).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let channel =
            Endpoint::try_from("http://body")?
                .connect_with_connector(tower::service_fn(move |_: Uri| {
                    let path = path.clone();
                    async move {
                        Ok::<_, std::io::Error>(TokioIo::new(UnixStream::connect(path).await?))
                    }
                }))
                .await?;
        Ok(BodyServiceClient::new(channel))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn plugin(name: &str, fake: &str, role: Role, setting: Option<(&str, &Path)>) -> Result<Plugin> {
    let fields = setting
        .map(|(name, path)| {
            let kind = Some(Kind::StringValue(path.to_string_lossy().into_owned()));
            (name.to_owned(), prost_types::Value { kind })
        })
        .into_iter()
        .collect();
    Ok(Plugin {
        name: name.to_owned(),
        program: Some(Program {
            path: PROGRAM.to_owned(),
            digest: Sha256::digest(std::fs::read(PROGRAM)?).to_vec().into(),
            arguments: ["fake", "plugin", fake].map(str::to_owned).to_vec(),
        }),
        settings: Some(prost_types::Struct { fields }),
        role: Some(role),
        ..Plugin::default()
    })
}

fn spec(place: &Place) -> Result<Spec> {
    let work = place.work();
    let connection = || Role::Connection(Connection::default());
    let route = |connection: &str| Route {
        connection: connection.to_owned(),
        brain: "mind".to_owned(),
        ..Route::default()
    };
    Ok(Spec {
        name: "try".to_owned(),
        plugins: vec![
            plugin("mind", "brain", Role::Brain(Brain::default()), None)?,
            plugin("desk", "computer", connection(), Some(("folder", &work)))?,
            plugin(
                "web",
                "tools",
                connection(),
                Some(("counter", &work.join("counter"))),
            )?,
        ],
        routes: vec![route("desk"), route("web")],
        ..Spec::default()
    })
}

async fn say(host: &mut BodyServiceClient<Channel>, text: &str) -> Result<()> {
    host.say(SayRequest {
        key: "first".to_owned(),
        brain: String::new(),
        source: "person".to_owned(),
        heard: Some(Heard {
            text: text.to_owned(),
            attachments: Vec::new(),
        }),
    })
    .await?;
    Ok(())
}

/// All that the brain said, from the first event to the text that begins with `done`.
async fn texts(host: &mut BodyServiceClient<Channel>) -> Result<Vec<String>> {
    let mut events = host
        .read_events(ReadEventsRequest::default())
        .await?
        .into_inner();
    let mut texts: Vec<String> = Vec::new();
    while !texts.last().is_some_and(|text| text.starts_with("done")) {
        let next = events.message().await?.ok_or("the events ended")?;
        if let Some(read_events_response::Message::Event(event)) = next.message
            && let Some(Data::Said(said)) = event.data
        {
            texts.push(said.say.unwrap_or_default().text);
        }
    }
    Ok(texts)
}

#[tokio::test]
async fn a_fake_body_does_the_lines_of_a_text() -> Result<()> {
    let place = Place::new()?;
    let _body = place.start()?;
    let work = tokio::time::timeout(LONGEST, async {
        let mut host = place.host().await?;
        host.configure(ConfigureRequest {
            spec: spec(&place)?.encode_to_vec().into(),
            replaces: 0,
        })
        .await?;
        let lines = "run echo one\nwrite a.txt two\nread a.txt\ncall count {}\nsay three";
        say(&mut host, lines).await?;
        texts(&mut host).await
    });
    let texts = work.await??;
    assert_eq!(
        texts,
        [
            "three",
            "done\nexit 0: one\ndone\ncontent: two\nanswer: 1\ndone"
        ]
    );
    assert_eq!(std::fs::read_to_string(place.work().join("a.txt"))?, "two");
    Ok(())
}

/// The core and the launcher die while a command runs.
#[tokio::test]
async fn a_body_that_is_killed_does_nothing_twice() -> Result<()> {
    let place = Place::new()?;
    let mut body = place.start()?;
    let work = tokio::time::timeout(LONGEST, async {
        let mut host = place.host().await?;
        host.configure(ConfigureRequest {
            spec: spec(&place)?.encode_to_vec().into(),
            replaces: 0,
        })
        .await?;
        let lines =
            "run echo x >> runs; while [ ! -e go ]; do sleep 0.02; done; echo over\nsay two";
        say(&mut host, lines).await?;
        while !place.work().join("runs").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        body.kill().await?;
        // It ends while no core is there to hear of it.
        std::fs::write(place.work().join("go"), "")?;
        body = place.start()?;
        texts(&mut place.host().await?).await
    });
    let texts = work.await??;
    assert_eq!(texts, ["two", "done\nexit 0: over\ndone"]);
    assert_eq!(std::fs::read_to_string(place.work().join("runs"))?, "x\n");
    Ok(())
}

/// Prints every open descriptor above 2, and `over`.
const LOOK: &str =
    "n=3; while [ $n -lt 1024 ]; do [ -e /proc/$$/fd/$n ] && echo $n; n=$((n+1)); done; echo over";

#[tokio::test]
async fn nothing_that_the_launcher_was_given_open_goes_on() -> Result<()> {
    // Open in every program that this process starts, as on some CI runners.
    let extra = File::open("/dev/null")?;
    rustix::io::fcntl_setfd(&extra, FdFlags::empty())?;
    let place = Place::new()?;
    let _body = place.start()?;
    let work = tokio::time::timeout(LONGEST, async {
        let mut host = place.host().await?;
        let mut spec = spec(&place)?;
        let shell = Path::new("/bin/sh").canonicalize()?;
        let mut looks = plugin("look", "", Role::Connection(Connection::default()), None)?;
        looks.program = Some(Program {
            digest: Sha256::digest(std::fs::read(&shell)?).to_vec().into(),
            path: shell.to_string_lossy().into_owned(),
            arguments: vec!["-c".to_owned(), LOOK.to_owned()],
        });
        spec.plugins.push(looks);
        spec.routes.push(Route {
            connection: "look".to_owned(),
            brain: "mind".to_owned(),
            ..Route::default()
        });
        host.configure(ConfigureRequest {
            spec: spec.encode_to_vec().into(),
            replaces: 0,
        })
        .await?;
        let log = place.0.join("body/logs/look.log");
        let printed = loop {
            let printed = std::fs::read_to_string(&log).unwrap_or_default();
            if let Some((first, _)) = printed.split_once("over\n") {
                break first.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        say(&mut host, &format!("run {LOOK}")).await?;
        Ok::<_, Box<dyn Error>>((printed, texts(&mut host).await?))
    });
    let (plugin, command) = work.await??;
    assert_eq!(plugin, "3\n4\n5\n6\n");
    assert_eq!(command, ["done\nexit 0: over"]);
    Ok(())
}

/// Starts a part of a body, asks it to end and waits until it has.
fn end_by(part: &str, ask: impl FnOnce(u32, std::io::PipeWriter)) -> Result<()> {
    let place = Place::new()?;
    let (parent_fd, held) = pipe()?;
    let mut command = std::process::Command::new(PROGRAM);
    command
        .args(["fake", part, "--parent-fd", "3", "--dir"])
        .arg(place.0.join("body"))
        .fd_mappings(vec![FdMapping {
            parent_fd: parent_fd.into(),
            child_fd: 3,
        }])?;
    let mut process = command.spawn()?;
    let socket = if part == "launcher" {
        "body/launcher.sock"
    } else {
        "body/body.sock"
    };
    while StdUnixStream::connect(place.0.join(socket)).is_err() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(process.try_wait()?.is_none(), "{part} ended by itself");
    ask(process.id(), held);
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < until {
        if let Some(status) = process.try_wait()? {
            assert!(status.success(), "{part}: {status}");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    process.kill()?;
    process.wait()?;
    Err(format!("{part} goes on").into())
}

#[test]
fn a_part_of_a_body_ends_with_its_parent_or_when_it_is_asked() -> Result<()> {
    for part in ["core", "launcher", "body"] {
        end_by(part, |_, held| drop(held))?;
        end_by(part, |number, _held| {
            let number = i32::try_from(number).ok().and_then(Pid::from_raw);
            assert!(number.is_some_and(|number| kill_process(number, Signal::TERM).is_ok()));
        })?;
    }
    Ok(())
}

#[tokio::test]
async fn a_body_that_ends_ends_its_plugins() -> Result<()> {
    let place = Place::new()?;
    let mut body = place.start()?;
    let work = tokio::time::timeout(LONGEST, async {
        let mut host = place.host().await?;
        host.configure(ConfigureRequest {
            spec: spec(&place)?.encode_to_vec().into(),
            replaces: 0,
        })
        .await?;
        say(&mut host, "say one").await?;
        texts(&mut host).await?;
        let kept = place.0.join("body/launcher/plugins");
        let running = || Ok::<_, std::io::Error>(std::fs::read_dir(&kept)?.count());
        assert_eq!(running()?, 3);
        let number = body
            .id()
            .and_then(|n| i32::try_from(n).ok())
            .and_then(Pid::from_raw);
        kill_process(number.ok_or("it ended by itself")?, Signal::TERM)?;
        assert!(body.wait().await?.success());
        // The launcher takes a plugin off this list when none of its processes is left.
        assert_eq!(running()?, 0);
        Ok(())
    });
    work.await?
}
