//! The way of an action: from the brain's `SendAction` through the core's check to the connection,
//! the reports back, the stops, and the questions after a loss.

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::body::v1alpha1::{
    ActionEnded, ActionLearned, ActionPiece, ActionSent, event::Data,
};
use adam_contract::core::v1alpha1::{ActionContent, End, EndReason, Outcome, UnconfirmedStop};
use adam_contract::plugin::v1alpha1::{
    Act, ActionAccepted, ActionOutput, ActionRefused, ActionReport, ActionState, ActionsForgotten,
    AskAction, CancelAction, CancelSending, Envelope, FollowOutput, ForgetActions, HaltDone,
    NotKnownYet, NotStarted, OpenAnswer, Refusal, Role, Running, SendAction, action_report,
    action_state, core_to_plugin, open_answer,
};
use prost::Message;

use super::checks::Checks;
use super::outputs::Output;
use super::{Core, to_plugin};
use crate::devices;
use crate::journal::actions::{Accepted, GivenUp, Known, Request, Sent, Stop};
use crate::journal::{Effects, JournalError};
use crate::key::{RepeatKey, prefix_of};
use crate::queue::Class;

/// The most bytes of detail an end carries.
const MAX_DETAIL: usize = 9 * 1024 * 1024;
/// Longest a brain may say that an action stays good.
const MOST_VALID_MS: u32 = 600_000;
/// Time a connection has to answer for the open actions of a unit.
const ANSWER_WITHIN_NS: i64 = 30_000_000_000;
/// Longer arguments or details are left out of an event.
const MOST_IN_EVENT: usize = 64 * 1024;
/// Most actions that one `HaltDone` or the status names, and the longest reason of one.
const MOST_UNCONFIRMED: usize = 64;
const MOST_REASON: usize = 200;
/// Why the core lists an action by itself.
const UNANSWERED: &str = "its connection has not said whether it still runs";
const BEYOND: &str = "its end is not where its output can be";

/// A unit whose connection has been asked about its open actions.
struct Asking {
    connection: String,
    registration: u64,
    /// The sendings without an answer.
    left: BTreeSet<(RepeatKey, u32)>,
    until_ns: i64,
}

/// What the core holds of actions beside the journal. None of it outlives the core.
#[derive(Default)]
pub(super) struct Actions {
    asking: BTreeMap<String, Asking>,
    /// The units that are not registered and may have open actions, with when those are given up.
    away: BTreeMap<String, i64>,
    /// Where the output of a sending ends, as far as it came.
    output_to: BTreeMap<RepeatKey, u64>,
    /// The outputs that flow and have not ended.
    pub(super) outputs: BTreeMap<RepeatKey, Output>,
    /// What waits for checkers.
    pub(super) checks: Checks,
    /// The actions that nobody confirmed to have stopped, with why.
    unconfirmed: BTreeMap<RepeatKey, String>,
    more_unconfirmed: bool,
}

impl Actions {
    /// `units` have open actions and are not registered.
    pub(super) fn new(units: BTreeSet<String>, due_ns: i64) -> Self {
        Self {
            away: units.into_iter().map(|unit| (unit, due_ns)).collect(),
            ..Self::default()
        }
    }

    /// The unit is not registered from now on.
    pub(super) fn unit_gone(&mut self, unit: &str, due_ns: i64) {
        self.asking.remove(unit);
        self.away.entry(unit.to_owned()).or_insert(due_ns);
    }

    /// What the status names beside a halt.
    pub(super) fn unconfirmed(&self) -> (Vec<UnconfirmedStop>, bool) {
        let listed = self
            .unconfirmed
            .iter()
            .take(MOST_UNCONFIRMED)
            .map(|(key, reason)| UnconfirmedStop {
                repeat_key: key.as_str().to_owned(),
                reason: reason.clone(),
            });
        let more = self.more_unconfirmed || self.unconfirmed.len() > MOST_UNCONFIRMED;
        (listed.collect(), more)
    }

    /// Keeps nothing of the actions whose keys begin with this, but that they may still run.
    pub(super) fn forget(&mut self, key_prefix: &str) {
        self.output_to
            .retain(|key, _| prefix_of(key.as_str()) != key_prefix);
    }

    /// A new halt or a resume: what was not listed is not known of any more.
    pub(super) fn forget_more(&mut self) {
        self.more_unconfirmed = false;
    }
}

fn state_of(known: Known) -> action_state::State {
    match known {
        Known::Ended(end) => action_state::State::Ended(end),
        Known::Running => action_state::State::Running(Running::default()),
        Known::NotKnownYet => action_state::State::NotKnownYet(NotKnownYet {}),
        Known::NotStarted => action_state::State::NotStarted(NotStarted {}),
    }
}

/// A due stop goes with the first word that a sending runs, not with every report of it.
fn without_a_known_stop(mut effects: Effects) -> Effects {
    if effects.started.is_empty() && effects.inputs.is_empty() {
        effects.stops.clear();
    }
    effects
}

/// Why a connection may not say this end, if it may not. `flows` says whether the action is an output
/// that flows, where that is known.
fn wrong_end(end: &End, flows: Option<bool>) -> Option<&'static str> {
    use EndReason as R;
    let only_an_output =
        end.position.is_some() || matches!(end.reason(), R::SenderGone | R::Watchdog);
    if end.outcome() == Outcome::Unspecified {
        Some("it gave an end without an outcome")
    } else if matches!(
        end.reason(),
        R::NoAnswer | R::AwayTooLong | R::OtherIdentity | R::NoLookup | R::MemoryLost | R::Denied
    ) {
        Some("it gave an end with a reason that only the core gives")
    } else if end.detail.len() > MAX_DETAIL {
        Some("it gave an end with more than 9 MiB of detail")
    } else if only_an_output && flows == Some(false) {
        Some("it gave the end of an output to another action")
    } else if (end.reason() == R::SenderGone && end.outcome() != Outcome::Cancelled)
        || (end.reason() == R::Watchdog && end.outcome() != Outcome::Failed)
    {
        Some("it gave an end with an outcome that its reason does not have")
    } else {
        None
    }
}

impl Core {
    pub(super) fn tell_state(&self, brain: &str, key: &str, state: action_state::State) {
        let state = ActionState {
            repeat_key: key.to_owned(),
            state: Some(state),
        };
        self.tell_brain(brain, core_to_plugin::Message::ActionState(state));
    }

    pub(super) fn refuse_action(&self, brain: &str, key: &str, refusal: Refusal, reason: &str) {
        let refused = ActionRefused {
            repeat_key: key.to_owned(),
            refusal: refusal.into(),
            reason: reason.to_owned(),
        };
        self.tell_brain(brain, core_to_plugin::Message::ActionRefused(refused));
    }

    /// Answers a `SendAction` that is not to be sent.
    fn answer_unsent(&self, brain: &str, key: &str, said: Accepted) {
        let (refusal, reason) = match said {
            Accepted::Send(_) => return,
            Accepted::Known(known) => return self.tell_state(brain, key, state_of(known)),
            Accepted::KeyUsed => (Refusal::KeyUsed, "the key was used for other content"),
            Accepted::NotOwnKey => (Refusal::Invalid, "the key is not the brain's"),
            Accepted::Halted => (Refusal::Halted, "the body is halted"),
        };
        self.refuse_action(brain, key, refusal, reason);
    }

    fn refuse_unwritten(&self, brain: &str, key: &str, error: &JournalError) {
        let refusal = match error {
            JournalError::DiskFull => Refusal::DiskFull,
            JournalError::Broken(_) => {
                crate::log::line(format_args!(
                    "an action of `{brain}` is not written: {error}"
                ));
                Refusal::Unspecified
            }
        };
        self.refuse_action(brain, key, refusal, "the action cannot be written down");
    }

    pub(super) fn send_action(&mut self, brain: &str, send: SendAction) {
        let text = send.repeat_key.as_str();
        let Ok(key) = RepeatKey::parse(text) else {
            return self.refuse_action(brain, text, Refusal::Invalid, "that is no repeat key");
        };
        if send.run_id != self.run_id {
            return self.refuse_action(brain, text, Refusal::Invalid, "the run is not this one");
        }
        if !(1..=MOST_VALID_MS).contains(&send.valid_for_ms) {
            let reason = "it is valid for 1 to 600,000 ms";
            return self.refuse_action(brain, text, Refusal::Invalid, reason);
        }
        if self.is_waiting(brain, text, Some(&send.content)) {
            return;
        }
        let now = self.now();
        self.pass_on(brain, &key, &send, now, false);
    }

    /// Looks at an action and sends it, or has the checkers of its device look at it first. One that
    /// they have `checked` is looked at as if it had just come: a halt or a new epoch may have come
    /// meanwhile.
    pub(super) fn pass_on(
        &mut self,
        brain: &str,
        key: &RepeatKey,
        send: &SendAction,
        came_ns: i64,
        checked: bool,
    ) {
        let text = key.as_str();
        match self.journal.asked_before(brain, key, &send.content) {
            Ok(None) => {}
            Ok(Some(said)) => return self.answer_unsent(brain, text, said),
            Err(error) => return self.refuse_unwritten(brain, text, &error),
        }
        // Also while the halt is not on the disk.
        if self.halted.is_some() {
            return self.answer_unsent(brain, text, Accepted::Halted);
        }
        let journal = &mut self.journal;
        // Those that wait take room too. One that was checked waits for none of them.
        let waiting = if checked {
            0
        } else {
            self.actions.checks.waiting_on(send.device_number)
        };
        let admitted = self.registry.admit(
            brain,
            &send.content,
            send.device_number,
            send.epoch,
            // When it cannot be counted, there is no room for one more.
            |device| {
                let open = journal.open_on(device).unwrap_or(u32::MAX);
                open.saturating_add(waiting)
            },
        );
        let admitted = match admitted {
            Ok(admitted) => admitted,
            Err(denied) => {
                return self.refuse_action(brain, text, denied.refusal, denied.reason);
            }
        };
        if !checked && !admitted.checkers.is_empty() {
            let checkers = admitted.checkers.iter().map(|&name| name.to_owned());
            let checkers = checkers.collect();
            return self.hold_for_checkers(brain, key.clone(), send.clone(), checkers);
        }
        let connection = admitted.connection.to_owned();
        let flows = admitted.action.piece.is_some();
        let (unit, max_ahead) = (admitted.unit.to_owned(), admitted.max_ahead);
        let device = admitted.device.to_owned();
        let request = Request {
            brain,
            key,
            unit: admitted.unit,
            identity: admitted.identity,
            device: admitted.device,
            action_type: &admitted.action_type,
            content: &send.content,
            end_can_be_looked_up: admitted.action.rule.end_can_be_looked_up,
            intent: admitted.action.needs_intent() || admitted.more_lasting,
        };
        let sending = match self.journal.intend(&[request]).map(|mut said| said.pop()) {
            Ok(Some(Accepted::Send(intent))) => intent.sending(),
            Ok(Some(said)) => return self.answer_unsent(brain, text, said),
            Ok(None) => return,
            Err(error) => return self.refuse_unwritten(brain, text, &error),
        };
        if flows {
            let device = (device.as_str(), send.device_number, send.epoch);
            let content = send.content.clone();
            let output = Output::new(
                brain,
                (&unit, &connection),
                device,
                content,
                sending,
                max_ahead,
            );
            self.actions.outputs.insert(key.clone(), output);
        }
        let own = connection == devices::HOST;
        let valid_ns = i64::from(send.valid_for_ms) * 1_000_000;
        let act = Act {
            content: send.content.clone(),
            envelope: Some(Envelope {
                run_id: self.run_id.clone(),
                device_number: send.device_number,
                epoch: send.epoch,
                expires_ns: came_ns.saturating_add(valid_ns),
                repeat_key: text.to_owned(),
                sending,
            }),
        };
        if let Some(session) = self.session_of(&connection) {
            let message = to_plugin(core_to_plugin::Message::Act(act.clone()));
            session.send(Class::Ordered(send.device_number), message);
        }
        let accepted = ActionAccepted {
            repeat_key: text.to_owned(),
            sending,
        };
        self.tell_brain(brain, core_to_plugin::Message::ActionAccepted(accepted));
        self.action_sent(brain, text, sending, &send.content);
        if own {
            self.serve_say(brain, key, sending, &act);
        }
    }

    fn action_sent(&mut self, brain: &str, key: &str, sending: u32, content: &[u8]) {
        let Ok(mut content) = ActionContent::decode(content) else {
            return;
        };
        let cut = content.arguments.len() > MOST_IN_EVENT;
        if cut {
            content.arguments.clear();
        }
        let sent = ActionSent {
            brain: brain.to_owned(),
            repeat_key: key.to_owned(),
            sending,
            content: Some(content),
            cut,
        };
        self.happened(brain, Data::ActionSent(sent));
    }

    pub(super) fn cancel_action(&mut self, brain: &str, cancel: &CancelAction) {
        let Ok(key) = RepeatKey::parse(&cancel.repeat_key) else {
            return;
        };
        if self.drop_waiting(brain, key.as_str()) {
            return;
        }
        self.stop_action(brain, &key);
    }

    /// Stops an action that was sent.
    pub(super) fn stop_action(&mut self, brain: &str, key: &RepeatKey) {
        self.cut_off(brain, key);
        match self.journal.cancel(brain, key) {
            Ok(effects) => self.deliver(effects),
            // The brain sends it again, as after its own start.
            Err(error) => crate::log::line(format_args!(
                "a cancel of `{brain}` is not on the disk: {error}"
            )),
        }
    }

    pub(super) fn ask_action(&mut self, brain: &str, ask: &AskAction) {
        let text = ask.repeat_key.as_str();
        if self.is_waiting(brain, text, None) {
            return;
        }
        let Ok(key) = RepeatKey::parse(text) else {
            return self.tell_state(brain, text, state_of(Known::NotStarted));
        };
        let known = match self.journal.state_of(brain, &key) {
            Ok(known) => known,
            Err(error) => {
                crate::log::line(format_args!(
                    "an action of `{brain}` cannot be read: {error}"
                ));
                return self.tell_state(brain, text, state_of(Known::NotKnownYet));
            }
        };
        let has_output = matches!(known, Known::Running | Known::Ended(_));
        self.tell_state(brain, text, state_of(known));
        if !has_output {
            return;
        }
        let Ok(Some((unit, sending))) = self.journal.of_key(&key) else {
            return;
        };
        let follow = FollowOutput {
            unit: unit.clone(),
            repeat_key: text.to_owned(),
            sending,
            from_offset: ask.output_from,
        };
        self.tell_reached(&unit, core_to_plugin::Message::FollowOutput(follow));
    }

    /// Tells the connection of a unit something, while it reaches the unit.
    pub(super) fn tell_reached(&self, unit: &str, message: core_to_plugin::Message) {
        if let Some(connection) = self.registry.reached_by(unit)
            && let Some(session) = self.session_of(connection)
        {
            session.send(Class::Ordered(0), to_plugin(message));
        }
    }

    pub(super) fn send_stops(&self, stops: Vec<Stop>) {
        for stop in stops {
            let cancel = CancelSending {
                unit: stop.unit.clone(),
                repeat_key: stop.key.as_str().to_owned(),
                sending: stop.sending,
                halt: stop.halt,
            };
            self.tell_reached(&stop.unit, core_to_plugin::Message::CancelSending(cancel));
        }
    }

    /// Tells the connection of a unit to let go of the keys that are settled.
    pub(super) fn send_forget(&mut self, unit: &str) {
        if unit == devices::HOST {
            return self.forget_own();
        }
        match self.journal.due(unit) {
            Ok(due) => self.forget_keys(unit, &due.forget),
            Err(error) => {
                crate::log::line(format_args!("the keys of `{unit}` cannot be read: {error}"))
            }
        }
    }

    pub(super) fn forget_keys(&self, unit: &str, keys: &[RepeatKey]) {
        if keys.is_empty() {
            return;
        }
        let forget = ForgetActions {
            unit: unit.to_owned(),
            repeat_keys: keys.iter().map(|key| key.as_str().to_owned()).collect(),
        };
        self.tell_reached(unit, core_to_plugin::Message::ForgetActions(forget));
    }

    /// A unit that is reached again is told what it has not carried out.
    pub(super) fn send_due(&mut self, unit: &str) {
        match self.journal.due(unit) {
            Ok(due) => {
                self.send_stops(due.stops);
                self.forget_keys(unit, &due.forget);
                self.send_erase(unit);
            }
            Err(error) => {
                crate::log::line(format_args!("what `{unit}` is due cannot be read: {error}"))
            }
        }
    }

    pub(super) fn actions_forgotten(&mut self, connection: &str, forgotten: &ActionsForgotten) {
        if !self.units.holds(connection, &forgotten.unit) {
            return;
        }
        let keys = forgotten.repeat_keys.iter();
        let keys: Vec<RepeatKey> = keys.filter_map(|key| RepeatKey::parse(key).ok()).collect();
        if let Some(slot) = self.plugins.get_mut(connection)
            && slot.watch.owes_halt_done()
        {
            let its_own = |key: &&RepeatKey| {
                let units = self.journal.letting_go(key).unwrap_or_default();
                units.contains(&forgotten.unit)
            };
            slot.let_go.extend(keys.iter().filter(its_own).cloned());
        }
        // What is not noted is told again.
        if let Err(error) = self.journal.forgotten(&forgotten.unit, &keys) {
            crate::log::line(format_args!(
                "what `{connection}` forgot is not on the disk: {error}"
            ));
        }
        self.prune_unconfirmed();
    }

    /// The sending that `connection` may speak of.
    fn spoken_of(
        &mut self,
        connection: &str,
        key: &str,
        sending: u32,
    ) -> Option<(RepeatKey, Sent)> {
        let key = RepeatKey::parse(key).ok()?;
        match self.journal.sent(&key, sending) {
            Ok(Some(sent)) if self.units.holds(connection, &sent.unit) => Some((key, sent)),
            Ok(_) => None,
            Err(error) => {
                crate::log::line(format_args!(
                    "an action of `{connection}` cannot be read: {error}"
                ));
                None
            }
        }
    }

    /// Whether an action is an output that flows, while its device is there.
    fn flows(&self, sent: &Sent) -> Option<bool> {
        let action = self
            .registry
            .action_of(&sent.unit, &sent.device, &sent.action_type)?;
        Some(action.piece.is_some())
    }

    /// Passes on what a report brought. One that the disk did not take is asked for again: the
    /// connection is started anew and registers its units.
    fn reported(&mut self, connection: &str, written: Result<Effects, JournalError>) -> bool {
        match written {
            Ok(effects) => {
                self.deliver(effects);
                self.prune_unconfirmed();
                true
            }
            Err(error) => {
                crate::log::line(format_args!(
                    "a report of `{connection}` is not on the disk: {error}"
                ));
                self.give_up_on(connection, "its report could not be written");
                false
            }
        }
    }

    pub(super) fn action_report(&mut self, connection: &str, report: ActionReport) {
        let Some((key, sent)) = self.spoken_of(connection, &report.repeat_key, report.sending)
        else {
            return;
        };
        let flows = self.flows(&sent);
        let Sent { unit, brain, .. } = sent;
        let now = self.now();
        let sending = report.sending;
        match report.report {
            Some(action_report::Report::Running(running)) => {
                let written = self.journal.running(&unit, &key, sending, &running, now);
                self.reported(connection, written);
            }
            Some(action_report::Report::Output(piece)) => {
                let running = Running::default();
                let written = self.journal.running(&unit, &key, sending, &running, now);
                if !self.reported(connection, written.map(without_a_known_stop)) {
                    return;
                }
                self.actions.output_to.insert(key, piece.next_offset);
                let event = ActionPiece {
                    repeat_key: report.repeat_key.clone(),
                    piece: Some(piece.clone()),
                };
                let output = ActionOutput {
                    repeat_key: report.repeat_key.clone(),
                    piece: Some(piece),
                };
                if let Some(session) = self.caught_up_session(&brain) {
                    let message = to_plugin(core_to_plugin::Message::ActionOutput(output));
                    session.send(Class::Stream(report.repeat_key), message);
                }
                self.happened(&brain, Data::ActionOutput(event));
            }
            Some(action_report::Report::Reached(reached)) => {
                let running = Running::default();
                let written = self.journal.running(&unit, &key, sending, &running, now);
                if self.reported(connection, written.map(without_a_known_stop)) {
                    self.output_reached(connection, &brain, &key, reached.position);
                }
            }
            Some(action_report::Report::Ended(mut end)) => {
                if let Some(why) = wrong_end(&end, flows) {
                    return self.give_up_on(connection, why);
                }
                if !self.place_end(&key, sending, &mut end) {
                    return self.give_up_on(connection, BEYOND);
                }
                let written = self.journal.ended(&unit, &key, sending, &end, now);
                if self.reported(connection, written) {
                    self.send_forget(&unit);
                }
            }
            Some(action_report::Report::NotStarted(_)) => {
                let written = self.journal.not_started(&unit, &key, sending, now);
                if self.reported(connection, written) {
                    self.output_over(&key);
                    self.send_forget(&unit);
                }
            }
            None => {}
        }
    }

    pub(super) fn open_answer(&mut self, connection: &str, answer: OpenAnswer) {
        let Some((key, sent)) = self.spoken_of(connection, &answer.repeat_key, answer.sending)
        else {
            return;
        };
        let flows = self.flows(&sent);
        let unit = sent.unit;
        let now = self.now();
        let sending = answer.sending;
        let mut wrong = None;
        let not_started = matches!(answer.answer, Some(open_answer::Answer::NotStarted(_)));
        let written = match answer.answer {
            // An answer comes again after each start, so a right one cannot be waited for.
            Some(open_answer::Answer::Ended(mut end)) => {
                match wrong_end(&end, flows).or_else(|| {
                    let placed = self.place_end(&key, sending, &mut end);
                    (!placed).then_some(BEYOND)
                }) {
                    Some(why) => {
                        wrong = Some(why);
                        self.journal.unknown(&unit, &key, sending, now)
                    }
                    None => self.journal.ended(&unit, &key, sending, &end, now),
                }
            }
            Some(open_answer::Answer::Running(running)) => {
                self.keep_running(&key);
                self.journal.running(&unit, &key, sending, &running, now)
            }
            Some(open_answer::Answer::NotStarted(_)) => {
                self.journal.not_started(&unit, &key, sending, now)
            }
            Some(open_answer::Answer::Unknown(_)) => {
                self.journal.unknown(&unit, &key, sending, now)
            }
            // It says nothing, so the action stays as it is.
            None => return,
        };
        if !self.reported(connection, written) {
            return;
        }
        if let Some(why) = wrong {
            return self.give_up_on(connection, why);
        }
        if not_started {
            self.output_over(&key);
        }
        self.send_forget(&unit);
        if let Some(asking) = self.actions.asking.get_mut(&unit) {
            asking.left.remove(&(key, sending));
            if asking.left.is_empty() {
                self.open_for_new(&unit);
            }
        }
    }

    /// Asks a connection that has registered a unit about these sendings. The unit takes no new
    /// action until it has answered, or the time is over.
    pub(super) fn await_answers(
        &mut self,
        unit: &str,
        connection: &str,
        registration: u64,
        left: BTreeSet<(RepeatKey, u32)>,
    ) {
        self.actions.away.remove(unit);
        if left.is_empty() {
            self.actions.asking.remove(unit);
            self.registry.answered(connection, unit, registration);
            return;
        }
        let asking = Asking {
            connection: connection.to_owned(),
            registration,
            left,
            until_ns: self.now().saturating_add(ANSWER_WITHIN_NS),
        };
        self.actions.asking.insert(unit.to_owned(), asking);
    }

    /// Where the output of a sending ends, as far as the core knows.
    pub(super) fn output_to(&self, key: &RepeatKey) -> u64 {
        self.actions.output_to.get(key).copied().unwrap_or(0)
    }

    /// Nothing more is waited for after the registration of the unit.
    fn open_for_new(&mut self, unit: &str) {
        let Some(asking) = self.actions.asking.remove(unit) else {
            return;
        };
        if self
            .registry
            .answered(&asking.connection, unit, asking.registration)
        {
            self.unit_changed(unit, "");
            self.send_devices();
        }
    }

    fn give_up_sendings(&mut self, unit: &str, sendings: &[(RepeatKey, u32)], why: GivenUp) {
        match self.journal.give_up(unit, sendings, why, self.now()) {
            Ok(effects) => self.deliver(effects),
            Err(error) => crate::log::line(format_args!(
                "the ends of `{unit}` are not on the disk: {error}"
            )),
        }
        self.prune_unconfirmed();
    }

    /// Gives up what nobody has told of in time.
    pub(super) fn give_up_overdue_actions(&mut self) {
        let now = self.now();
        let late: Vec<String> = self
            .actions
            .asking
            .iter()
            .filter(|(_, asking)| now >= asking.until_ns)
            .map(|(unit, _)| unit.clone())
            .collect();
        for unit in late {
            if let Some(asking) = self.actions.asking.get(&unit) {
                let left: Vec<_> = asking.left.iter().cloned().collect();
                self.give_up_sendings(&unit, &left, GivenUp::NoAnswer);
                self.open_for_new(&unit);
            }
        }
        let gone: Vec<String> = self
            .actions
            .away
            .iter()
            .filter(|(_, due)| now >= **due)
            .map(|(unit, _)| unit.clone())
            .collect();
        for unit in gone {
            self.actions.away.remove(&unit);
            self.give_up_open(&unit);
        }
    }

    /// Writes `uncertain` for what is open on a unit that was away too long.
    pub(super) fn give_up_open(&mut self, unit: &str) {
        match self.journal.open_of(unit) {
            Ok(open) => self.give_up_sendings(unit, &open, GivenUp::AwayTooLong),
            Err(error) => crate::log::line(format_args!(
                "the actions of `{unit}` cannot be read: {error}"
            )),
        }
    }

    /// The actions a connection could not confirm to have stopped.
    pub(super) fn unconfirmed_stops(&mut self, plugin: &str, done: HaltDone) {
        if done.unconfirmed.is_empty() && !done.more_unconfirmed {
            return;
        }
        let connection = self
            .plugins
            .get(plugin)
            .is_some_and(|slot| slot.wanted.role == Role::Connection);
        if !connection
            || done.unconfirmed.len() > MOST_UNCONFIRMED
            || done
                .unconfirmed
                .iter()
                .any(|stop| stop.reason.len() > MOST_REASON)
        {
            return self.give_up_on(plugin, "its answer to a halt is not one");
        }
        for stop in done.unconfirmed {
            // One of a unit that it has not registered again yet is still its own, and one that it
            // is being told to let go of was.
            let known = RepeatKey::parse(&stop.repeat_key).ok().and_then(|key| {
                let slot = self.plugins.get(plugin);
                if slot.is_some_and(|slot| {
                    slot.let_go.contains(&key) || slot.erased.contains(prefix_of(key.as_str()))
                }) {
                    return Some(key);
                }
                let may_be_its = |unit: &String| !self.units.held_by_another(plugin, unit);
                let its_own = match self.journal.of_key(&key).ok()? {
                    Some((unit, _)) => may_be_its(&unit),
                    None => self.journal.letting_go(&key).ok()?.iter().any(may_be_its),
                };
                its_own.then_some(key)
            });
            let Some(key) = known else {
                return self.give_up_on(plugin, "it named an action that is not its own");
            };
            self.actions.unconfirmed.insert(key, stop.reason);
        }
        self.actions.more_unconfirmed |= done.more_unconfirmed;
        self.prune_unconfirmed();
        self.halt_changed();
    }

    /// While the body is halted: puts on the list what may still run on units whose connection is not
    /// there to answer for it, or has not said yet what became of it. Whether there was any.
    pub(super) fn list_unanswered(&mut self) -> bool {
        if self.halted.is_none() {
            return false;
        }
        let unanswered = match self.journal.unanswered() {
            Ok(unanswered) => unanswered,
            Err(error) => {
                crate::log::line(format_args!("the open actions cannot be read: {error}"));
                return false;
            }
        };
        let listed = self.actions.unconfirmed.len();
        for (unit, key) in unanswered {
            // The core answers for its own device.
            let answered = unit == devices::HOST
                || self.registry.is_registered(&unit) && !self.actions.asking.contains_key(&unit);
            if !answered {
                self.actions
                    .unconfirmed
                    .entry(key)
                    .or_insert_with(|| UNANSWERED.to_owned());
            }
        }
        self.actions.unconfirmed.len() > listed
    }

    /// Takes from the list what has ended since, and what the core let go of.
    pub(super) fn prune_unconfirmed(&mut self) {
        let listed = self.actions.unconfirmed.len();
        let journal = &mut self.journal;
        self.actions
            .unconfirmed
            .retain(|key, _| journal.may_run(key).unwrap_or(true));
        if self.actions.unconfirmed.len() < listed {
            self.halt_changed();
        }
    }

    /// Tells the readers of the body of an end.
    pub(super) fn action_ended(&mut self, brain: &str, key: &RepeatKey, end: &End) {
        self.actions.output_to.remove(key);
        self.output_over(key);
        let mut end = end.clone();
        let cut = end.detail.len() > MOST_IN_EVENT;
        if cut {
            end.detail.clear();
        }
        let ended = ActionEnded {
            repeat_key: key.as_str().to_owned(),
            end: Some(end),
            cut,
        };
        self.happened(brain, Data::ActionEnded(ended));
    }

    /// Tells the readers of the body what was learned late of an action.
    pub(super) fn action_learned(&mut self, brain: &str, mut learned: ActionLearned) {
        use adam_contract::plugin::v1alpha1::late_answer::Answer;
        if let Some(Answer::Ended(end)) = learned.answer.as_mut().and_then(|a| a.answer.as_mut())
            && end.detail.len() > MOST_IN_EVENT
        {
            end.detail.clear();
        }
        self.happened(brain, Data::ActionLearned(learned));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_names_as_many_as_it_may_and_says_that_there_are_more() {
        let mut actions = Actions::default();
        let key = |number: usize| RepeatKey::parse(&format!("key-{number:03}")).unwrap();
        for number in 0..MOST_UNCONFIRMED {
            actions.unconfirmed.insert(key(number), String::new());
        }
        let (named, more) = actions.unconfirmed();
        assert_eq!((named.len(), more), (MOST_UNCONFIRMED, false));

        actions
            .unconfirmed
            .insert(key(MOST_UNCONFIRMED), String::new());
        let (named, more) = actions.unconfirmed();
        assert_eq!((named.len(), more), (MOST_UNCONFIRMED, true));
    }
}
