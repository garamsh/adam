//! Stand-ins that keep the contracts and do little else: a core, a launcher and the plugins. Each can
//! be told to break one rule, so that a suite can be shown to notice.

use std::io;

use adam_contract::kind::{Package, PackageError};
use adam_contract::plugin::v1alpha1::{Hello, Role, StartInfo};
use adam_sdk::session::{CONTRACT, Session, SessionError};
use adam_sdk::start::Inherited;
use prost_types::value::Kind;

pub mod brain;
pub mod computer;
pub mod core;
pub mod files;
pub(crate) mod forgetful;
pub mod launcher;
mod mend;
pub mod microphone;
pub mod model;
pub mod screen;
pub mod speaker;
pub mod tools;

/// The rules that a fake is told to break.
#[derive(Clone, Debug, Default)]
pub struct Faults(Vec<String>);

impl Faults {
    /// From the values of `--broken`, for a part that knows these. Another name is an error, since the
    /// fake would keep every rule and a test would think that it does not.
    pub fn new(names: Vec<String>, known: &[&[&str]]) -> Result<Self, String> {
        for name in &names {
            if !known.iter().any(|part| part.contains(&name.as_str())) {
                return Err(format!("there is no `{name}` to break in it"));
            }
        }
        Ok(Self(names))
    }

    /// Whether this one is to be broken.
    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|fault| fault == name)
    }

    /// Their names.
    pub fn names(&self) -> &[String] {
        &self.0
    }
}

/// Why a fake gave up.
#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    /// The system.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The session with the core.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// A package of a kind.
    #[error(transparent)]
    Package(#[from] PackageError),
    /// The settings of the spec.
    #[error("the setting `{0}` {1}")]
    Setting(&'static str, &'static str),
    /// The other side broke the contract, or this one did.
    #[error("{0}")]
    Broken(String),
}

/// A plugin this crate can play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FakePlugin {
    /// Follows a script in the text it hears.
    Brain,
    /// `command` and `files` on a folder.
    Computer,
    /// `microphone`, which hears a file.
    Microphone,
    /// `monitor`, `pointer` and `keyboard` of a computer that shows one color.
    Screen,
    /// `speaker`, which is heard in a file.
    Speaker,
    /// A tool server.
    Tools,
}

impl FakePlugin {
    /// By its name on the command line.
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "brain" => Some(Self::Brain),
            "computer" => Some(Self::Computer),
            "microphone" => Some(Self::Microphone),
            "screen" => Some(Self::Screen),
            "speaker" => Some(Self::Speaker),
            "tools" => Some(Self::Tools),
            _ => None,
        }
    }

    /// The rules that it can be told to break.
    pub fn faults(self) -> &'static [&'static [&'static str]] {
        match self {
            Self::Brain => &[brain::FAULTS],
            Self::Computer => &[computer::FAULTS, files::FAULTS, mend::FAULTS],
            Self::Microphone => &[microphone::FAULTS],
            Self::Screen => &[screen::FAULTS],
            Self::Speaker => &[speaker::FAULTS, mend::FAULTS],
            Self::Tools => &[tools::FAULTS, mend::FAULTS],
        }
    }

    fn kinds(self) -> &'static [&'static str] {
        match self {
            Self::Brain => &[
                "text", "command", "files", "tools", "speaker", "monitor", "pointer",
            ],
            Self::Computer => &["command", "files"],
            Self::Microphone => &["microphone"],
            Self::Screen => &["monitor", "pointer", "keyboard"],
            Self::Speaker => &["speaker"],
            Self::Tools => &["tools"],
        }
    }

    /// Runs it on what this process inherited, until the core is gone.
    pub fn run_inherited(self, faults: Faults) -> Result<(), FakeError> {
        let inherited = Inherited::take()?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(self.run(inherited, faults))
    }

    /// Runs it on two sockets.
    pub async fn run(self, inherited: Inherited, faults: Faults) -> Result<(), FakeError> {
        let Inherited {
            main,
            halt,
            info,
            key,
        } = inherited;
        let names = self.kinds();
        let packages: Vec<Package> = Package::common()?
            .into_iter()
            .filter(|package| {
                let name = package.version.name.split('/').nth(1);
                names.iter().any(|wanted| name == Some(*wanted))
            })
            .collect();
        let role = match self {
            Self::Brain => Role::Brain,
            _ => Role::Connection,
        };
        let hello = Hello {
            contract: CONTRACT.to_owned(),
            program: "adam-conformance".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            role: role.into(),
            kinds: packages.iter().map(|p| p.version.clone()).collect(),
            features: Vec::new(),
        };
        let session = Session::open(mend::behind(main, &faults)?, halt, hello, packages).await?;
        let result = match self {
            Self::Brain => brain::run(session, &info, key, &faults).await,
            Self::Computer => computer::run(session, info, faults).await,
            Self::Microphone => microphone::run(session, &info, &faults).await,
            Self::Screen => screen::run(session, &info, faults).await,
            Self::Speaker => speaker::run(session, &info, faults).await,
            Self::Tools => tools::run(session, &info, &faults).await,
        };
        match result {
            Err(FakeError::Session(SessionError::CoreLost)) => Ok(()),
            result => result,
        }
    }
}

fn setting<'a>(info: &'a StartInfo, name: &str) -> Option<&'a Kind> {
    info.settings.as_ref()?.fields.get(name)?.kind.as_ref()
}

fn text_setting(info: &StartInfo, name: &str) -> Option<String> {
    match setting(info, name)? {
        Kind::StringValue(text) => Some(text.clone()),
        Kind::NumberValue(number) => Some(number.to_string()),
        _ => None,
    }
}

fn texts_setting(info: &StartInfo, name: &str) -> Vec<String> {
    let Some(Kind::ListValue(list)) = setting(info, name) else {
        return Vec::new();
    };
    list.values
        .iter()
        .filter_map(|value| match &value.kind {
            Some(Kind::StringValue(text)) => Some(text.clone()),
            _ => None,
        })
        .collect()
}
