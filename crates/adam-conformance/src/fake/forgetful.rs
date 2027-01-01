//! What a connection answers that keeps nothing on a disk.

use adam_contract::plugin::v1alpha1::{
    ActionReport, ActionsErased, ActionsForgotten, OpenAnswer, Unknown, action_report::Report,
    core_to_plugin, open_answer::Answer, plugin_to_core,
};
use adam_sdk::session::{Outbox, SessionError};

/// Answers the questions about what a connection of before did: it knows nothing of them.
pub async fn answer(out: &Outbox, message: core_to_plugin::Message) -> Result<(), SessionError> {
    match message {
        core_to_plugin::Message::AskOpen(ask) => {
            for open in ask.sendings {
                out.send(plugin_to_core::Message::OpenAnswer(OpenAnswer {
                    repeat_key: open.repeat_key,
                    sending: open.sending,
                    answer: Some(Answer::Unknown(Unknown {})),
                }))
                .await?;
            }
            Ok(())
        }
        core_to_plugin::Message::ForgetActions(forget) => {
            out.send(plugin_to_core::Message::ActionsForgotten(
                ActionsForgotten {
                    unit: forget.unit,
                    repeat_keys: forget.repeat_keys,
                },
            ))
            .await
        }
        core_to_plugin::Message::EraseActions(erase) => {
            out.send(plugin_to_core::Message::ActionsErased(ActionsErased {
                unit: erase.unit,
                key_prefix: erase.key_prefix,
            }))
            .await
        }
        _ => Ok(()),
    }
}

/// Reports of a sending.
pub async fn report(
    out: &Outbox,
    key: &str,
    sending: u32,
    report: Report,
) -> Result<(), SessionError> {
    out.send(plugin_to_core::Message::ActionReport(ActionReport {
        repeat_key: key.to_owned(),
        sending,
        report: Some(report),
    }))
    .await
}
