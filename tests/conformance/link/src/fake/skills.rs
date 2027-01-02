//! A part with one `skills` device over a folder, as little of it as the suite of the kind looks at.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_contract::start::v1alpha1::Start;
use adam_kinds::skills::{
    KIND, Read, ReadEnd, ReadFailure, ReadFailureReason, Skill, SkillList, Values,
};
use adam_sdk::connection::{Connection, Event, Program, Sending, Unsure};
use adam_sdk::device::{Kind, Limits, Observation, Offer, Reach, Unit};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::link::Link;
use adam_sdk::session::SessionError;
use prost::Message as _;

const DEVICE: u32 = 1;
const MAX_TEXT: usize = 256 << 10;

/// The one rule that it breaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Broken {
    /// It says nothing of what it could not read.
    HidesUnread,
    /// It says of what it cannot read that there is no such skill.
    UnreadIsMissing,
    /// It follows a link out of the folder.
    FollowsLinks,
    /// It does not say how much of a text it left out.
    CutsSilently,
    /// It tells its list once.
    NeverRenews,
}

impl Broken {
    /// All of them with their names.
    pub const ALL: [(&'static str, Self); 5] = [
        ("hides-unread", Self::HidesUnread),
        ("unread-is-missing", Self::UnreadIsMissing),
        ("follows-links", Self::FollowsLinks),
        ("cuts-silently", Self::CutsSilently),
        ("never-renews", Self::NeverRenews),
    ];
}

struct Source {
    root: PathBuf,
    broken: Option<Broken>,
}

impl Source {
    /// The name, the summary and the whole text of a skill.
    fn find(&self, id: &str) -> Result<(String, String, String), ReadFailureReason> {
        if id.starts_with('.') || id.contains(['/', '\0']) {
            return Err(ReadFailureReason::NoSkill);
        }
        let path = fs::canonicalize(self.root.join(id).join("SKILL.md"))
            .map_err(|_| ReadFailureReason::NoSkill)?;
        let root = fs::canonicalize(&self.root).map_err(|_| ReadFailureReason::Unread)?;
        if !path.starts_with(root) && self.broken != Some(Broken::FollowsLinks) {
            return Err(ReadFailureReason::Unread);
        }
        let text = fs::read_to_string(path).map_err(|_| ReadFailureReason::Unread)?;
        let field = |key: &str| {
            let found = text.lines().find_map(|line| line.strip_prefix(key));
            found.map(str::to_owned).ok_or(ReadFailureReason::Unread)
        };
        Ok((field("name: ")?, field("description: ")?, text))
    }

    fn list(&self) -> SkillList {
        let mut ids: Vec<String> = fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        ids.sort();
        let mut list = SkillList::default();
        for id in ids {
            match self.find(&id) {
                Ok((name, summary, _)) => list.skills.push(Skill {
                    id,
                    name,
                    summary,
                    from: "folder".to_owned(),
                }),
                Err(ReadFailureReason::Unread) if self.broken != Some(Broken::HidesUnread) => {
                    list.unread = format!("{id} cannot be read");
                }
                Err(_) => {}
            }
        }
        list
    }

    fn read(&self, id: &str) -> End {
        match self.find(id) {
            Ok((name, _, mut text)) => {
                let cut = text.floor_char_boundary(MAX_TEXT);
                let dropped = text.len() - cut;
                text.truncate(cut);
                let dropped_bytes = match self.broken {
                    Some(Broken::CutsSilently) => 0,
                    _ => u64::try_from(dropped).unwrap_or(u64::MAX),
                };
                let end = ReadEnd {
                    name,
                    text,
                    dropped_bytes,
                };
                End::done(end.encode_to_vec())
            }
            Err(mut reason) => {
                if self.broken == Some(Broken::UnreadIsMissing) {
                    reason = ReadFailureReason::NoSkill;
                }
                let mut end = End::new(Outcome::Failed, Why::Kind, "no text");
                let failure = ReadFailure {
                    reason: reason.into(),
                };
                end.detail = failure.encode_to_vec().into();
                end
            }
        }
    }
}

/// What the part was started with: its name and its folder.
fn started() -> std::io::Result<(String, PathBuf)> {
    let start = Start::decode(fs::read(Path::new("/proc/self/fd/5"))?.as_slice())
        .map_err(std::io::Error::other)?;
    let folder = start.settings.as_ref().and_then(|settings| {
        match settings.fields.get("folder")?.kind.as_ref()? {
            prost_types::value::Kind::StringValue(folder) => Some(PathBuf::from(folder)),
            _ => None,
        }
    });
    let folder = folder.ok_or_else(|| std::io::Error::other("no setting folder"))?;
    Ok((start.name, folder))
}

/// Runs on this link until the core is lost.
///
/// # Errors
///
/// When it was started with no folder, or the core broke the contract.
pub async fn run(
    link: Link,
    broken: Option<Broken>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (unit, root) = started()?;
    match serve(link, unit, Source { root, broken }).await {
        Err(SessionError::CoreLost) => Ok(()),
        ended => Ok(ended?),
    }
}

async fn serve(link: Link, unit: String, source: Source) -> Result<(), SessionError> {
    let program = Program {
        name: "never.seen skills".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let kind = Kind::parse(KIND.package).map_err(|_| SessionError::Misuse("no kind"))?;
    let mut connection = Connection::open(link, program, vec![kind]).await?;
    let values = Values {
        source: "folder".to_owned(),
    };
    let offer = Offer {
        number: DEVICE,
        name: "skills".to_owned(),
        kind: KIND.name.to_owned(),
        values: values.encode_to_vec().into(),
        limits: Limits {
            max_open_actions: 8,
            ..Limits::default()
        },
        ..Offer::default()
    };
    let unit = Unit {
        name: unit,
        reach: Reach::InBox,
        devices: vec![offer],
        ..Unit::default()
    };
    connection.register(unit).await?;

    let mut told: Option<SkillList> = None;
    let mut sequence = 0;
    let mut numbered = false;
    let mut ends: HashMap<Sending, End> = HashMap::new();
    let mut poll = tokio::time::interval(Duration::from_millis(200));
    loop {
        tokio::select! {
            event = connection.next() => {
                let reporter = connection.reporter();
                match event? {
                    Event::Registered { .. } => {
                        numbered = true;
                        told = None;
                    }
                    Event::Act(action) => {
                        let sending = action.sending;
                        let late = action.start_before.since(connection.now()).is_zero();
                        let read = Read::decode(&action.arguments[..]).ok().filter(|read| {
                            read.encode_to_vec()[..] == action.arguments[..]
                        });
                        match read {
                            _ if late => {
                                reporter.not_started(&sending, Why::Unspecified, "").await?;
                            }
                            Some(read) if action.device == DEVICE && action.action == "read" => {
                                if !ends.contains_key(&sending) {
                                    let end = source.read(&read.id);
                                    ends.insert(sending.clone(), end.clone());
                                    reporter.ended(&sending, end).await?;
                                }
                            }
                            _ => {
                                reporter.not_started(&sending, Why::Invalid, "").await?;
                            }
                        }
                    }
                    Event::Halt { epoch } | Event::Release { epoch, .. } => {
                        connection.stopped(epoch, Unsure::default()).await?;
                    }
                    Event::Ask { sending, .. } => {
                        let end = ends.get(&sending).cloned();
                        let unknown = || End::new(Outcome::Unknown, Why::Unspecified, "");
                        reporter.ended(&sending, end.unwrap_or_else(unknown)).await?;
                    }
                    Event::Forget { unit, keys } => reporter.forgotten(&unit, &keys).await?,
                    Event::Erase { unit, origin } => reporter.erased(&unit, &origin).await?,
                    _ => {}
                }
            }
            _ = poll.tick() => {}
        }
        if !numbered || (source.broken == Some(Broken::NeverRenews) && told.is_some()) {
            continue;
        }
        let list = source.list();
        if told.as_ref() != Some(&list) {
            sequence += 1;
            let data = list.encode_to_vec();
            let said = Observation::new(DEVICE, "skills", sequence, connection.now(), data);
            connection.reporter().observe(said).await?;
            told = Some(list);
        }
    }
}
