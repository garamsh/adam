//! A fake checker. It denies what the setting `deny` names, `<device> <action>`, asks about what `ask`
//! names, and allows all else that it can judge.

use std::time::Duration;

use adam_contract::plugin::v1alpha1::{
    Check, CheckerSettings, Judgement, StartInfo, Verdict, core_to_plugin, plugin_to_core,
    start_info,
};
use adam_sdk::judge::{Kinds, verdict};
use adam_sdk::session::{Event, Session};

use crate::fake::{FakeError, Faults, text_setting};

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "allows-unknown",
    "allows-unseen-pieces",
    "answers-twice",
    "answers-late",
    "gives-no-reason",
    "ignores-halt",
    "says-nothing-of-pieces",
];

/// Runs the plugin until the core is lost.
pub async fn run(mut session: Session, info: &StartInfo, faults: &Faults) -> Result<(), FakeError> {
    let settings = match &info.role {
        Some(start_info::Role::Checker(settings)) => settings.clone(),
        _ => CheckerSettings::default(),
    };
    let kinds = Kinds::new(&settings)?;
    let denied = text_setting(info, "deny").unwrap_or_default();
    let asked = text_setting(info, "ask").unwrap_or_default();
    let out = session.outbox();
    loop {
        match session.next().await? {
            Event::Message(core_to_plugin::Message::Check(check)) => {
                if check.piece.is_some() && faults.has("says-nothing-of-pieces") {
                    continue;
                }
                if faults.has("answers-late") {
                    tokio::time::sleep(Duration::from_millis(2500)).await;
                }
                let verdict = judge(&check, &kinds, (&denied, &asked), faults);
                if faults.has("answers-twice") {
                    out.send(plugin_to_core::Message::Verdict(verdict.clone()))
                        .await?;
                }
                out.send(plugin_to_core::Message::Verdict(verdict)).await?;
            }
            Event::Halt { epoch } | Event::Release { epoch, .. } => {
                if !faults.has("ignores-halt") {
                    session.halt_done(epoch).await?;
                }
            }
            _ => {}
        }
    }
}

fn judge(check: &Check, kinds: &Kinds, (denied, asked): (&str, &str), faults: &Faults) -> Verdict {
    let read = if check.piece.is_some() && faults.has("allows-unseen-pieces") {
        // It looks at the action that opened the output, and not at the piece.
        kinds.read(&Check {
            piece: None,
            ..check.clone()
        })
    } else {
        kinds.read(check)
    };
    let (judgement, reason) = match read {
        Ok(checked) => {
            let named = format!("{} {}", checked.device, checked.action.rule.r#type);
            if named == denied {
                (Judgement::Deny, "the setting denies it".to_owned())
            } else if named == asked {
                (Judgement::Ask, "the setting wants a person".to_owned())
            } else {
                (Judgement::Allow, String::new())
            }
        }
        Err(_) if faults.has("allows-unknown") => (Judgement::Allow, String::new()),
        Err(problem) => (Judgement::Deny, problem),
    };
    let reason = if faults.has("gives-no-reason") {
        String::new()
    } else {
        reason
    };
    verdict(check.number, judgement, reason)
}
