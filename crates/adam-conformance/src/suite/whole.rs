//! The core in a whole body: a fake launcher starts the fake plugins of this program. One brain has
//! both seats, or two brains have one each. The seat that works has the
//! way to the host too.

use std::path::Path;
use std::time::Duration;

use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::body::v1alpha1::{
    Brain, ConfigureRequest, Connection, Plugin, ReadEventsRequest, Route, Seat, Spec, event::Data,
    plugin::Role, read_events_response,
};
use adam_contract::command::v1alpha1::StartEnd;
use adam_contract::core::v1alpha1::{End, EndReason, Outcome as Ended};
use prost::Message;
use prost_types::value::Kind;
use tokio::process::Child;
use tonic::transport::Channel;

use crate::suite::body::host_of;
use crate::suite::core::{is, say};
use crate::suite::place::{TempFolder, spawn, this_program};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

const ONE: &str = "one";
const TWO: &str = "two";
/// The longest that a whole body has for a text.
const PATIENCE: Duration = Duration::from_secs(20);
/// A sample of the format that the fake speaker prefers.
const SAMPLE_BYTES: u64 = 2;

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new("one brain with both seats speaks and works", |s| {
            speaks_and_works(s, [ONE, ONE])
        }),
        Check::new("two brains with a seat each speak and work", |s| {
            speaks_and_works(s, [ONE, TWO])
        }),
        Check::new(
            "a brain that speaks loses its seat to another one",
            loses_its_seat,
        ),
        Check::new(
            "a brain reads a picture, clicks in it and sees what changed",
            sees_and_clicks,
        ),
    ]
}

struct Whole {
    folder: TempFolder,
    _launcher: Child,
    _core: Child,
    host: BodyServiceClient<Channel>,
    /// The last event that was read.
    read: u64,
    said: u32,
}

impl Whole {
    /// The brains of the seats `fast`, which speaks, and `deep`, which works.
    async fn new(subject: Subject, seats: [&str; 2]) -> Result<Self, Failure> {
        let folder = TempFolder::new()?;
        let body = folder.body();
        let to = |arguments: &[String]| {
            let mut all = arguments.to_vec();
            all.extend(["--dir".to_owned(), body.to_string_lossy().into_owned()]);
            all
        };
        let launcher = this_program(&["fake", "launcher"])?;
        let launcher = spawn(
            Path::new(&launcher.path),
            &to(&launcher.arguments),
            &body.join("launcher.log"),
            Vec::new(),
        )?;
        let core = spawn(
            &subject.program,
            &to(&subject.arguments),
            &body.join("core.log"),
            Vec::new(),
        )?;
        let host = host_of(&body).await?;
        let mut whole = Self {
            folder,
            _launcher: launcher,
            _core: core,
            host,
            read: 0,
            said: 0,
        };
        whole.seat(seats).await?;
        Ok(whole)
    }

    async fn seat(&mut self, [fast, deep]: [&str; 2]) -> Outcome {
        let brain = || Role::Brain(Brain::default());
        let connection = || Role::Connection(Connection::default());
        let work = self.folder.work();
        let seat = |name: &str, brain: &str| Seat {
            name: name.to_owned(),
            brain: brain.to_owned(),
        };
        let route = |connection: &str, seat: &str| Route {
            connection: connection.to_owned(),
            seat: seat.to_owned(),
            ..Route::default()
        };
        let spec = Spec {
            name: "whole".to_owned(),
            plugins: vec![
                plugin(ONE, "brain", brain(), None)?,
                plugin(TWO, "brain", brain(), None)?,
                plugin(
                    "mouth",
                    "speaker",
                    connection(),
                    Some(("heard", &self.folder.path().join("heard"))),
                )?,
                plugin("desk", "computer", connection(), Some(("folder", &work)))?,
                plugin(
                    "screen",
                    "screen",
                    connection(),
                    Some(("came", &self.folder.path().join("came"))),
                )?,
            ],
            seats: vec![seat("fast", fast), seat("deep", deep)],
            routes: vec![
                route("mouth", "fast"),
                route("desk", "deep"),
                route("screen", "deep"),
                route("host", "deep"),
            ],
            ..Spec::default()
        };
        let request = ConfigureRequest {
            spec: spec.encode_to_vec().into(),
            replaces: 0,
        };
        self.host.configure(request).await?;
        Ok(())
    }

    async fn says(&mut self, brain: &str, text: &str) -> Outcome {
        self.said += 1;
        let mut said = say(&format!("text-{}", self.said), text);
        brain.clone_into(&mut said.brain);
        self.host.say(said).await?;
        Ok(())
    }

    /// The next event that `pick` takes.
    async fn event<T>(
        &mut self,
        what: &str,
        mut pick: impl FnMut(Data) -> Option<T>,
    ) -> Result<T, Failure> {
        let request = ReadEventsRequest {
            after: self.read,
            types: Vec::new(),
        };
        let mut events = self.host.read_events(request).await?.into_inner();
        let found = tokio::time::timeout(PATIENCE, async {
            loop {
                let next = events.message().await?.ok_or("the events ended")?;
                let Some(read_events_response::Message::Event(event)) = next.message else {
                    continue;
                };
                self.read = event.id;
                if let Some(found) = event.data.and_then(&mut pick) {
                    return Ok::<_, Failure>(found);
                }
            }
        });
        found
            .await
            .map_err(|_| Failure(format!("nothing came of: {what}")))?
    }

    /// The key of the next action of this brain, but for what it says.
    async fn action(&mut self, brain: &str) -> Result<String, Failure> {
        self.event(&format!("an action of {brain}"), |data| match data {
            Data::ActionSent(sent) if sent.brain == brain => {
                let says = sent.content.is_some_and(|content| content.r#type == "say");
                (!says).then_some(sent.repeat_key)
            }
            _ => None,
        })
        .await
    }

    async fn end(&mut self, key: &str) -> Result<End, Failure> {
        self.event("the end of an action", |data| match data {
            Data::ActionEnded(ended) if ended.repeat_key == key => ended.end,
            _ => None,
        })
        .await
    }

    /// The brain does this line, to its end.
    async fn does(&mut self, brain: &str, line: &str) -> Result<End, Failure> {
        self.says(brain, line).await?;
        let key = self.action(brain).await?;
        let end = self.end(&key).await?;
        is(&end, Ended::Done, EndReason::Unspecified)?;
        Ok(end)
    }

    async fn plays(&mut self, brain: &str) -> Outcome {
        let before = self.heard();
        let end = self.does(brain, "play 4800").await?;
        ensure(
            end.position == Some(4800) && self.heard() == before + 4800,
            format!("it ended at {:?}, of {}", end.position, self.heard()),
        )
    }

    async fn works(&mut self, brain: &str) -> Outcome {
        let end = self.does(brain, "run echo work").await?;
        let end = StartEnd::decode(end.detail)?;
        ensure(end.head == "work\n", format!("it wrote {:?}", end.head))
    }

    /// How many samples were heard.
    fn heard(&self) -> u64 {
        let heard = std::fs::metadata(self.folder.path().join("heard"));
        heard.map_or(0, |file| file.len() / SAMPLE_BYTES)
    }
}

fn plugin(
    name: &str,
    fake: &str,
    role: Role,
    setting: Option<(&str, &Path)>,
) -> Result<Plugin, Failure> {
    let fields = setting.into_iter().map(|(name, path)| {
        let kind = Some(Kind::StringValue(path.to_string_lossy().into_owned()));
        (name.to_owned(), prost_types::Value { kind })
    });
    Ok(Plugin {
        name: name.to_owned(),
        program: Some(this_program(&["fake", "plugin", fake])?),
        settings: Some(prost_types::Struct {
            fields: fields.collect(),
        }),
        role: Some(role),
        ..Plugin::default()
    })
}

async fn speaks_and_works(subject: Subject, seats: [&'static str; 2]) -> Outcome {
    let mut whole = Whole::new(subject, seats).await?;
    let [fast, deep] = seats;
    whole.plays(fast).await?;
    whole.works(deep).await
}

async fn loses_its_seat(subject: Subject) -> Outcome {
    let mut whole = Whole::new(subject, [ONE, ONE]).await?;
    // Longer than the check has.
    whole.says(ONE, "play 4800000").await?;
    let sound = whole.action(ONE).await?;
    let begun = tokio::time::timeout(PATIENCE, async {
        while whole.heard() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    begun
        .await
        .map_err(|_| Failure("nothing is heard".to_owned()))?;
    whole.seat([TWO, ONE]).await?;
    let end = whole.end(&sound).await?;
    is(&end, Ended::Cancelled, EndReason::SenderGone)?;
    let heard = whole.heard();
    ensure(
        end.position == Some(heard),
        format!(
            "{heard} samples were heard, and it ended at {:?}",
            end.position
        ),
    )?;
    whole.plays(TWO).await?;
    whole.works(ONE).await
}

/// The fake brain reads in the shared memory of the fake screen, and the core between them passes no pixel
/// on.
async fn sees_and_clicks(subject: Subject) -> Outcome {
    let mut whole = Whole::new(subject, [ONE, ONE]).await?;
    for _ in 0..3 {
        whole.says(ONE, "click 30 40").await?;
        let text = whole
            .event("what the brain says", |data| match data {
                Data::Said(said) => said.say.map(|say| say.text),
                _ => None,
            })
            .await?;
        let colors = text
            .strip_prefix("done\nit was ")
            .and_then(|text| text.split_once(" and is "));
        ensure(
            colors.is_some_and(|(before, now)| before != now),
            format!("the brain says: {text}"),
        )?;
    }
    let came = std::fs::read_to_string(whole.folder.path().join("came"))?;
    let click = "down 272 at 30 40\nup 272 at 30 40\n";
    ensure(came == click.repeat(3), format!("it came in as:\n{came}"))
}
