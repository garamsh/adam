//! Which messages of the plugin contract each role sends.

use adam_contract::plugin::v1beta1::{Role, plugin_to_core::Message};

/// Whether a plugin of this role may send the message.
pub(super) fn may_send(role: Role, message: &Message) -> bool {
    match message {
        Message::Hello(_) | Message::Pong(_) => true,
        Message::RegisterUnit(_)
        | Message::UnitReach(_)
        | Message::WithdrawUnit(_)
        | Message::StreamPiece(_)
        | Message::OpenPool(_)
        | Message::ClosePool(_)
        | Message::OpenAnswer(_)
        | Message::ActionReport(_)
        | Message::ActionsForgotten(_)
        | Message::ActionsErased(_) => role == Role::Connection,
        Message::SendAction(_)
        | Message::SendPiece(_)
        | Message::CancelAction(_)
        | Message::AskAction(_)
        | Message::StateWrite(_)
        | Message::BrainReport(_)
        | Message::ModelUseReport(_)
        | Message::ReturnSlot(_) => role == Role::Brain,
        Message::Verdict(_) => role == Role::Checker,
    }
}

#[cfg(test)]
mod tests {
    use adam_contract::plugin::v1beta1::{BrainReport, Pong, UnitReach};
    use adam_contract::checker::v1alpha1::Verdict;

    use super::*;

    #[test]
    fn a_message_of_one_role_is_not_taken_from_the_other() {
        let brain = Message::BrainReport(BrainReport::default());
        let connection = Message::UnitReach(UnitReach::default());
        let every = Message::Pong(Pong::default());

        assert!(may_send(Role::Brain, &brain));
        assert!(!may_send(Role::Connection, &brain));
        assert!(may_send(Role::Connection, &connection));
        assert!(!may_send(Role::Brain, &connection));
        assert!(may_send(Role::Brain, &every));
        assert!(may_send(Role::Connection, &every));
        assert!(may_send(Role::Checker, &every));
    }

    #[test]
    fn only_a_checker_gives_a_verdict() {
        let verdict = Message::Verdict(Verdict::default());

        assert!(may_send(Role::Checker, &verdict));
        assert!(!may_send(Role::Brain, &verdict));
        assert!(!may_send(Role::Connection, &verdict));
        assert!(!may_send(
            Role::Checker,
            &Message::UnitReach(UnitReach::default())
        ));
    }
}
