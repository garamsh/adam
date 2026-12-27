//! A whole fake body: the core and the launcher in one process, and the three fake plugins that they
//! start. A host configures it, says a text and reads what came of it.

use std::error::Error;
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
use hyper_util::rt::TokioIo;
use prost::Message;
use prost_types::value::Kind;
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
