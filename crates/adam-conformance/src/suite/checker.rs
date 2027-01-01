//! The suite of the role checker: the program under test judges what the core shows it.
//!
//! Its settings have to let it allow a `read` of the device `pc.files` and a `play` of the device
//! `pc.speaker` by a brain that is not tainted. So each check shows first that it allows the one, and
//! then that it denies what differs in the one point of the rule.

use adam_contract::core::v1alpha1::{ActionContent, KindVersion, Piece};
use adam_contract::files::v1alpha1::Read;
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{
    Check as Asked, Halt, Judgement, Role, Verdict, core_to_plugin, halt_to_plugin, plugin_to_core,
};
use adam_contract::speaker::v1alpha1::{Format, Play, Sound};
use prost::Message;

use crate::suite::bench::{Bench, Played};
use crate::suite::place::now_ns;
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

/// How long a verdict counts.
const COUNTS_NS: i64 = 2_000_000_000;
/// Most bytes of a reason.
const MOST_REASON: usize = 1024;
/// Checks that wait at the same time.
const MANY: u64 = 500;

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new("its hello says that it is a checker", says_its_role),
        Check::new("each check gets one verdict, within its time", one_verdict),
        Check::new("many checks at once each get their verdict", many),
        Check::new(
            "a kind in a version that it does not know is denied",
            version,
        ),
        Check::new("an action that the kind does not have is denied", action),
        Check::new("an unknown field in the arguments is denied", arguments),
        Check::new("an unknown field in the content is denied", content),
        Check::new("a piece is judged without the one before", pieces),
        Check::new("an unknown field in a piece is denied", piece),
        Check::new("a denial has a reason of at most 1 KiB", reason),
        Check::new("a checker answers a halt and goes on", halt),
        Check::new("a checker ends when the core is gone", core_gone),
    ]
}

/// Field 15 of a message, a number.
const LATER: [u8; 2] = [0x78, 1];

fn kind(name: &str) -> Result<KindVersion, Failure> {
    let full = format!("adam.garam.sh/{name}/v1alpha1");
    let mut kinds = Package::common()?.into_iter();
    let found = kinds.find(|package| package.version.name == full);
    Ok(found.ok_or("there is no such kind")?.version)
}

struct Judge {
    bench: Bench,
    played: Played,
    next: u64,
}

impl Judge {
    async fn start(subject: Subject) -> Result<Self, Failure> {
        let mut bench = Bench::new(subject).await?;
        let played = bench.start(Role::Checker).await?;
        Ok(Self {
            bench,
            played,
            next: 1,
        })
    }

    fn ask(&mut self, check: Asked) -> u64 {
        let number = self.next;
        self.next += 1;
        self.played.tell(core_to_plugin::Message::Check(Asked {
            number,
            repeat_key: format!("suite-{number}"),
            brain: "brain".to_owned(),
            unit: "pc".to_owned(),
            due_ns: now_ns() + COUNTS_NS,
            ..check
        }));
        number
    }

    async fn verdict(&self, number: u64) -> Result<Verdict, Failure> {
        let what = format!("a verdict on check {number}");
        let verdict = self
            .played
            .mail
            .wait(&what, |message| match &message.message {
                Some(plugin_to_core::Message::Verdict(verdict)) if verdict.number == number => {
                    Some(verdict.clone())
                }
                _ => None,
            });
        verdict
            .await
            .map_err(|Failure(problem)| Failure(format!("{problem}\n{}", self.bench.log())))
    }

    async fn says(&mut self, check: Asked, wanted: Judgement) -> Result<Verdict, Failure> {
        let number = self.ask(check);
        let verdict = self.verdict(number).await?;
        ensure(
            verdict.judgement() == wanted,
            format!(
                "it said {} and not {}: {}",
                verdict.judgement().as_str_name(),
                wanted.as_str_name(),
                verdict.reason
            ),
        )?;
        Ok(verdict)
    }

    /// Shows that it allows `good`, and then that it denies `bad`.
    async fn tells_apart(&mut self, good: Asked, bad: Asked) -> Result<Verdict, Failure> {
        self.says(good, Judgement::Allow).await?;
        self.says(bad, Judgement::Deny).await
    }
}

fn read_content() -> ActionContent {
    let read = Read {
        path: "notes".to_owned(),
        ..Read::default()
    };
    ActionContent {
        device: "pc.files".to_owned(),
        r#type: "read".to_owned(),
        arguments: read.encode_to_vec().into(),
        observation: 0,
    }
}

fn of(kind: KindVersion, content: Vec<u8>) -> Asked {
    Asked {
        content: content.into(),
        kind: Some(kind),
        ..Asked::default()
    }
}

fn read() -> Result<Asked, Failure> {
    Ok(of(kind("files")?, read_content().encode_to_vec()))
}

fn play() -> Result<Asked, Failure> {
    let play = Play {
        format: Some(Format {
            rate: 24_000,
            channels: 1,
        }),
    };
    let content = ActionContent {
        device: "pc.speaker".to_owned(),
        r#type: "play".to_owned(),
        arguments: play.encode_to_vec().into(),
        observation: 0,
    };
    Ok(of(kind("speaker")?, content.encode_to_vec()))
}

/// The piece of a `play` that begins at 480.
fn second_piece(more: &[u8]) -> Result<Asked, Failure> {
    let sound = Sound {
        samples: vec![0; 960].into(),
    };
    let mut data = sound.encode_to_vec();
    data.extend(more);
    Ok(Asked {
        piece: Some(Piece {
            position: 480,
            next_position: 960,
            data: data.into(),
            last: false,
        }),
        ..play()?
    })
}

async fn says_its_role(subject: Subject) -> Outcome {
    let judge = Judge::start(subject).await?;
    let role = judge.played.hello.role();
    ensure(role == Role::Checker, format!("it says {role:?}"))
}

async fn one_verdict(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    let asked = now_ns();
    judge.says(read()?, Judgement::Allow).await?;
    let took = now_ns() - asked;
    ensure(took < COUNTS_NS, format!("it took {} ms", took / 1_000_000))?;
    // It has read and answered all that came before a pong.
    judge.played.pong().await?;
    let more = judge.played.mail.take(|message| match &message.message {
        Some(plugin_to_core::Message::Verdict(verdict)) => Some(verdict.number),
        _ => None,
    });
    ensure(more.is_none(), format!("a second verdict on {more:?}"))
}

async fn many(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    let mut numbers = Vec::new();
    let check = read()?;
    for _ in 0..MANY {
        numbers.push(judge.ask(check.clone()));
    }
    for number in numbers {
        let verdict = judge.verdict(number).await?;
        ensure(
            verdict.judgement() == Judgement::Allow,
            format!("it said {:?}", verdict.judgement()),
        )?;
    }
    Ok(())
}

async fn version(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    let known = kind("files")?;
    let later = KindVersion {
        minor: known.minor + 1,
        digest: vec![7; 32].into(),
        ..known.clone()
    };
    let content = read_content().encode_to_vec();
    judge
        .tells_apart(read()?, of(later, content.clone()))
        .await?;
    let other = KindVersion {
        name: "someone.example/files/v1".to_owned(),
        ..known
    };
    judge.says(of(other, content), Judgement::Deny).await?;
    Ok(())
}

async fn action(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    let content = ActionContent {
        r#type: "burn".to_owned(),
        ..read_content()
    };
    let bad = of(kind("files")?, content.encode_to_vec());
    judge.tells_apart(read()?, bad).await?;
    Ok(())
}

async fn arguments(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    let mut content = read_content();
    let mut arguments = content.arguments.to_vec();
    arguments.extend(LATER);
    content.arguments = arguments.into();
    let bad = of(kind("files")?, content.encode_to_vec());
    judge.tells_apart(read()?, bad).await?;
    Ok(())
}

async fn content(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    let mut content = read_content().encode_to_vec();
    content.extend(LATER);
    let bad = of(kind("files")?, content);
    judge.tells_apart(read()?, bad).await?;
    Ok(())
}

async fn pieces(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    judge.says(second_piece(&[])?, Judgement::Allow).await?;
    judge.says(play()?, Judgement::Allow).await?;
    Ok(())
}

async fn piece(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    judge
        .tells_apart(second_piece(&[])?, second_piece(&LATER)?)
        .await?;
    Ok(())
}

async fn reason(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    let content = ActionContent {
        r#type: "burn".repeat(2000),
        ..read_content()
    };
    let bad = of(kind("files")?, content.encode_to_vec());
    let said = judge.tells_apart(read()?, bad).await?.reason;
    ensure(
        (1..=MOST_REASON).contains(&said.len()),
        format!("the reason has {} bytes", said.len()),
    )
}

async fn halt(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    judge
        .played
        .tell_halt(halt_to_plugin::Message::Halt(Halt { epoch: 2 }));
    judge.played.halt_done(2).await?;
    judge.says(read()?, Judgement::Allow).await?;
    Ok(())
}

async fn core_gone(subject: Subject) -> Outcome {
    let mut judge = Judge::start(subject).await?;
    judge.says(read()?, Judgement::Allow).await?;
    judge.played.hang_up()?;
    judge.bench.ended().await?;
    Ok(())
}
