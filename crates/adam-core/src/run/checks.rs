//! The checkers of a route: what waits for their verdicts, and what becomes of it. An action that waits
//! is here and nowhere else. It was not sent, and a core that dies has nothing of it (ADR 0027).

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::core::v1alpha1::Piece;
use adam_contract::plugin::v1alpha1::{
    Check, CoreToPlugin, Judgement, NotKnownYet, NotStarted, PieceRefused, Refusal, Role,
    SendAction, SendPiece, Verdict, action_state::State, core_to_plugin,
};
use adam_sdk::unapplied::{MOST_UNAPPLIED, size_of};
use bytes::Bytes;

use super::{Core, to_plugin};
use crate::key::RepeatKey;
use crate::queue::Class;

/// How long a verdict counts.
const COUNTS_NS: i64 = 2_000_000_000;
/// Most bytes of the reason of a verdict.
const MOST_REASON: usize = 1024;

/// What the checkers say of an action or a piece, taken together.
pub(super) enum Ruled {
    /// It goes on.
    Passes,
    /// It does not, with the words of the strictest.
    Denied(String),
    /// One of them said nothing that counts, and why.
    Unheard(String),
}

/// A check that is out.
struct Out {
    key: RepeatKey,
    of_a_piece: bool,
    /// The checkers that have said nothing yet.
    left: BTreeSet<String>,
    /// A checker wants a person to say, with its words.
    asks: Option<String>,
    due_ns: i64,
}

/// An action that waits for its verdicts.
struct Waiting {
    brain: String,
    key: RepeatKey,
    device: u64,
    send: SendAction,
    came_ns: i64,
    check: u64,
    passes: bool,
    /// What came behind it, when it opens an output that flows.
    pieces: Vec<SendPiece>,
    /// What a piece counts that came when the ones before it were as many as may wait.
    refused: Option<usize>,
}

/// All that waits for checkers.
#[derive(Default)]
pub(super) struct Checks {
    last: u64,
    out: BTreeMap<u64, Out>,
    /// In the order they came.
    waiting: Vec<Waiting>,
}

impl Checks {
    /// How many actions of a device wait.
    pub(super) fn waiting_on(&self, device: u64) -> u32 {
        let waiting = self.waiting.iter().filter(|held| held.device == device);
        u32::try_from(waiting.count()).unwrap_or(u32::MAX)
    }

    fn held(&mut self, brain: &str, key: &str) -> Option<&mut Waiting> {
        let mut waiting = self.waiting.iter_mut();
        waiting.find(|held| held.brain == brain && held.key.as_str() == key)
    }

    /// The core itself stood still for this long, and read no verdict meanwhile.
    pub(super) fn not_watched(&mut self, since_ns: i64) {
        for out in self.out.values_mut() {
            out.due_ns = out.due_ns.saturating_add(since_ns);
        }
    }
}

/// The check in a message to a checker.
fn check_in(message: &CoreToPlugin) -> Option<&Check> {
    match &message.message {
        Some(core_to_plugin::Message::Check(check)) => Some(check),
        _ => None,
    }
}

impl Core {
    /// Shows each of these checkers an action, or a piece with the content of the action that opened
    /// its output. Returns the number of the check.
    pub(super) fn ask_checkers(
        &mut self,
        checkers: BTreeSet<String>,
        (brain, key): (&str, &RepeatKey),
        device: u64,
        content: Bytes,
        piece: Option<Piece>,
        valid_ns: i64,
    ) -> u64 {
        let due_ns = self.now().saturating_add(valid_ns.min(COUNTS_NS));
        let checks = &mut self.actions.checks;
        checks.last += 1;
        let number = checks.last;
        let of_a_piece = piece.is_some();
        let place = self.registry.place_of(device);
        let check = Check {
            number,
            content,
            piece,
            repeat_key: key.as_str().to_owned(),
            brain: brain.to_owned(),
            unit: place.map_or_else(String::new, |(unit, _)| unit.to_owned()),
            kind: place.map(|(_, kind)| kind.clone()),
            tainted: self.is_tainted(brain),
            due_ns,
        };
        for checker in &checkers {
            if let Some(session) = self.session_of(checker) {
                let message = core_to_plugin::Message::Check(check.clone());
                session.send(Class::Ordered(0), to_plugin(message));
            }
        }
        let out = Out {
            key: key.clone(),
            of_a_piece,
            left: checkers,
            asks: None,
            due_ns,
        };
        self.actions.checks.out.insert(number, out);
        number
    }

    /// Keeps an action until its checkers have answered.
    pub(super) fn hold_for_checkers(
        &mut self,
        brain: &str,
        key: RepeatKey,
        send: SendAction,
        checkers: BTreeSet<String>,
    ) {
        let (device, content) = (send.device_number, send.content.clone());
        let valid_ns = i64::from(send.valid_for_ms) * 1_000_000;
        let check = self.ask_checkers(checkers, (brain, &key), device, content, None, valid_ns);
        let waiting = Waiting {
            brain: brain.to_owned(),
            key,
            device,
            send,
            came_ns: self.now(),
            check,
            passes: false,
            pieces: Vec::new(),
            refused: None,
        };
        self.actions.checks.waiting.push(waiting);
    }

    /// Answers a `SendAction` or an `AskAction` under the key of an action that waits. Says whether
    /// there is one.
    pub(super) fn is_waiting(&mut self, brain: &str, key: &str, content: Option<&Bytes>) -> bool {
        let Some(held) = self.actions.checks.held(brain, key) else {
            return false;
        };
        if content.is_some_and(|content| *content != held.send.content) {
            let reason = "the key was used for other content";
            self.refuse_action(brain, key, Refusal::KeyUsed, reason);
        } else {
            self.tell_state(brain, key, State::NotKnownYet(NotKnownYet {}));
        }
        true
    }

    /// Keeps a piece whose action still waits. Says whether it does.
    pub(super) fn holds_piece(&mut self, brain: &str, send: &SendPiece) -> bool {
        let Some(held) = self.actions.checks.held(brain, &send.repeat_key) else {
            return false;
        };
        let piece = send.piece.clone().unwrap_or_default();
        let waits: usize = held
            .pieces
            .iter()
            .filter_map(|held| held.piece.as_ref())
            .map(size_of)
            .sum();
        if held.refused.is_none() && waits + size_of(&piece) <= MOST_UNAPPLIED {
            held.pieces.push(send.clone());
            return true;
        }
        held.refused.get_or_insert(size_of(&piece));
        let last = held.pieces.last().and_then(|held| held.piece.as_ref());
        let refused = PieceRefused {
            repeat_key: send.repeat_key.clone(),
            position: last.map_or(0, |piece| piece.next_position),
            reason: "as much waits as may wait before the output opens".to_owned(),
        };
        let class = Class::AmongStates(send.repeat_key.clone());
        self.tell_as(class, brain, core_to_plugin::Message::PieceRefused(refused));
        true
    }

    /// Drops an action that waits. Says whether there was one.
    pub(super) fn drop_waiting(&mut self, brain: &str, key: &str) -> bool {
        let waiting = &mut self.actions.checks.waiting;
        let Some(at) = waiting
            .iter()
            .position(|held| held.brain == brain && held.key.as_str() == key)
        else {
            return false;
        };
        let held = waiting.remove(at);
        self.forget_checks(&held.key);
        self.tell_state(brain, key, State::NotStarted(NotStarted {}));
        self.release_waiting(held.device);
        true
    }

    /// Nobody waits for the verdicts on what has this key any more.
    pub(super) fn forget_checks(&mut self, key: &RepeatKey) {
        let out = &mut self.actions.checks.out;
        let had = out.len();
        out.retain(|_, out| out.key != *key);
        if out.len() == had {
            return;
        }
        // What its checkers have not read yet would only hold up the next.
        for slot in self.plugins.values() {
            if slot.wanted.role == Role::Checker
                && let Some(session) = &slot.session
            {
                session.take_back(|message| {
                    check_in(message).is_some_and(|check| check.repeat_key == key.as_str())
                });
            }
        }
    }

    /// Takes what a checker says.
    pub(super) fn verdict(&mut self, checker: &str, verdict: Verdict) {
        let judgement = verdict.judgement();
        if judgement == Judgement::Unspecified {
            return self.give_up_on(checker, "it gave a verdict that says nothing");
        }
        let now = self.now();
        let Some(out) = self.actions.checks.out.get_mut(&verdict.number) else {
            return;
        };
        // The next look at what is due tells the brain.
        if now > out.due_ns || !out.left.remove(checker) {
            return;
        }
        let mut reason = verdict.reason;
        reason.truncate(reason.floor_char_boundary(MOST_REASON));
        match judgement {
            Judgement::Deny => {
                if reason.is_empty() {
                    "a checker does not allow it".clone_into(&mut reason);
                }
                return self.ruled(verdict.number, Ruled::Denied(reason));
            }
            Judgement::Ask => {
                out.asks.get_or_insert(reason);
            }
            Judgement::Allow | Judgement::Unspecified => {}
        }
        if out.left.is_empty() {
            let ruled = match out.asks.take() {
                None => Ruled::Passes,
                Some(why) => {
                    let mut words =
                        "a person would have to allow it, and nobody can be asked".to_owned();
                    if !why.is_empty() {
                        words.push_str(": ");
                        words.push_str(&why);
                    }
                    Ruled::Denied(words)
                }
            };
            self.ruled(verdict.number, ruled);
        }
    }

    /// Does what the checkers together said.
    fn ruled(&mut self, number: u64, ruled: Ruled) {
        let Some(out) = self.actions.checks.out.remove(&number) else {
            return;
        };
        if out.of_a_piece {
            return self.piece_ruled(&out.key, number, ruled);
        }
        let waiting = &mut self.actions.checks.waiting;
        let Some(at) = waiting.iter().position(|held| held.check == number) else {
            return;
        };
        let (refusal, reason) = match ruled {
            Ruled::Passes => {
                waiting[at].passes = true;
                let device = waiting[at].device;
                return self.release_waiting(device);
            }
            Ruled::Denied(reason) => (Refusal::Denied, reason),
            Ruled::Unheard(reason) => (Refusal::Away, reason),
        };
        let held = waiting.remove(at);
        self.refuse_action(&held.brain, held.key.as_str(), refusal, &reason);
        self.release_waiting(held.device);
    }

    /// Sends the actions of a device that have passed and wait for none before them.
    fn release_waiting(&mut self, device: u64) {
        loop {
            let waiting = &mut self.actions.checks.waiting;
            let Some(at) = waiting.iter().position(|held| held.device == device) else {
                return;
            };
            if !waiting[at].passes {
                return;
            }
            let held = waiting.remove(at);
            let (brain, key) = (held.brain, held.key);
            self.pass_on(&brain, &key, &held.send, held.came_ns, true);
            for piece in held.pieces {
                self.send_piece(&brain, piece);
            }
            if let Some(size) = held.refused {
                self.wants_room(&key, size);
            }
        }
    }

    /// Ends the checks whose time is over.
    pub(super) fn give_up_overdue_checks(&mut self) {
        let now = self.now();
        let out = self.actions.checks.out.iter();
        let late = out.filter(|(_, out)| now > out.due_ns);
        let late: Vec<(u64, Option<String>)> = late
            .map(|(number, out)| (*number, out.left.first().cloned()))
            .collect();
        for (number, checker) in late {
            let checker = checker.unwrap_or_default();
            let reason = format!("the checker `{checker}` did not answer in time");
            self.ruled(number, Ruled::Unheard(reason));
        }
    }

    /// A checker was welcomed.
    pub(super) fn checker_there(&mut self, checker: &str) {
        let units = self.registry.set_checker(checker, true);
        self.checker_changed(units);
    }

    /// When the plugin was a checker: what waits for its word does not go on.
    pub(super) fn checker_lost(&mut self, plugin: &str) {
        let checker = self
            .plugins
            .get(plugin)
            .is_some_and(|slot| slot.wanted.role == Role::Checker);
        if !checker {
            return;
        }
        let units = self.registry.set_checker(plugin, false);
        let out = self.actions.checks.out.iter();
        let unheard: Vec<u64> = out
            .filter(|(_, out)| out.left.contains(plugin))
            .map(|(number, _)| *number)
            .collect();
        for number in unheard {
            let reason = format!("the checker `{plugin}` has ended");
            self.ruled(number, Ruled::Unheard(reason));
        }
        self.checker_changed(units);
    }

    fn checker_changed(&mut self, units: Vec<String>) {
        for unit in units {
            self.unit_changed(&unit, "");
        }
        self.send_devices();
    }

    /// Refuses every action that waits.
    pub(super) fn refuse_waiting(&mut self, refusal: Refusal, reason: &str) {
        for held in std::mem::take(&mut self.actions.checks.waiting) {
            self.forget_checks(&held.key);
            self.refuse_action(&held.brain, held.key.as_str(), refusal, reason);
        }
    }

    /// Drops what a brain that is gone had waiting. It asks for it when it is back.
    pub(super) fn drop_waiting_of(&mut self, brain: &str) {
        let waiting = std::mem::take(&mut self.actions.checks.waiting);
        let (gone, left): (Vec<_>, Vec<_>) =
            waiting.into_iter().partition(|held| held.brain == brain);
        self.actions.checks.waiting = left;
        for held in gone {
            self.forget_checks(&held.key);
            self.release_waiting(held.device);
        }
    }
}
