//! The checker toward the core: it answers each check as it comes.

use adam_contract::plugin::v1alpha1::{
    Check, CheckerSettings, Hello, Judgement, Role, Verdict, core_to_plugin, plugin_to_core,
    start_info,
};
use adam_sdk::judge::{Kinds, verdict};
use adam_sdk::session::{CONTRACT, Event, Session, SessionError};
use adam_sdk::start::Inherited;

use crate::log;
use crate::rules::{Rules, RulesError};

/// Why the plugin ended other than by the loss of the core.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    /// The rules cannot be used.
    #[error(transparent)]
    Rules(#[from] RulesError),
    /// The session with the core failed.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// The runtime failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Runs the plugin until the core is lost.
///
/// # Errors
///
/// When a rule cannot be read, before it says hello, or the session fails.
pub async fn run(inherited: Inherited) -> Result<(), PluginError> {
    let settings = match inherited.info.role {
        Some(start_info::Role::Checker(settings)) => settings,
        _ => CheckerSettings::default(),
    };
    let kinds = Kinds::new(&settings).map_err(RulesError::from)?;
    let rules = Rules::read(inherited.info.settings.unwrap_or_default(), &kinds)?;
    let hello = Hello {
        contract: CONTRACT.to_owned(),
        program: "adam-rules".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        role: Role::Checker.into(),
        kinds: Vec::new(),
        features: Vec::new(),
    };
    let session = Session::open(inherited.main, inherited.halt, hello, []).await?;
    match serve(session, &kinds, &rules).await {
        Err(SessionError::CoreLost) => Ok(()),
        served => Ok(served?),
    }
}

async fn serve(mut session: Session, kinds: &Kinds, rules: &Rules) -> Result<(), SessionError> {
    let out = session.outbox();
    loop {
        match session.next().await? {
            Event::Message(core_to_plugin::Message::Check(check)) => {
                let verdict = judge(&check, kinds, rules);
                out.send(plugin_to_core::Message::Verdict(verdict)).await?;
            }
            // It holds nothing that a halt could stop.
            Event::Halt { epoch } | Event::Release { epoch, .. } => {
                session.halt_done(epoch).await?;
            }
            _ => {}
        }
    }
}

fn judge(check: &Check, kinds: &Kinds, rules: &Rules) -> Verdict {
    let (judgement, reason) = match kinds.read(check) {
        Ok(checked) => rules.judge(&checked),
        Err(problem) => (Judgement::Deny, problem),
    };
    if judgement != Judgement::Allow {
        // Without the arguments: they may hold what belongs in no log.
        log::line(format_args!(
            "{} of `{}`: {}: {reason}",
            check.repeat_key,
            check.brain,
            judgement.as_str_name()
        ));
    }
    verdict(check.number, judgement, reason)
}
