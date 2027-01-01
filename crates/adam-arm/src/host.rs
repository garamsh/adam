//! What holds the arm and attaches it to a body, as a host does with a device of its own. The arm is
//! looked at beside the session with the core, so that nothing the core or the link does holds it up.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adam_contract::core::v1alpha1::{DeviceLimits, End, EndReason, Outcome, StreamEvent};
use adam_contract::plugin::v1alpha1::{
    ActionReport, ActionsErased, ActionsForgotten, DeviceOffer, Hello, OpenAnswer, Reach, Reached,
    RegisterUnit, Role, StreamPiece, Unknown, action_report::Report, core_to_plugin,
    open_answer::Answer, plugin_to_core,
};
use adam_sdk::receive::{Action, Cut, Piece};
use adam_sdk::session::{CONTRACT, Clock, Event, Outbox, Session, SessionError};
use prost::Message;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{MissedTickBehavior, interval};

use crate::arm::{Arm, MAX_AHEAD, Output, Told, WATCHDOG};
use crate::kind::{EnableFailure, Phase, State, Targets};
use crate::{ArmError, KIND, package};

/// How often the arm is looked at.
const TICK: Duration = Duration::from_millis(5);
/// How often the core is told where it is, while it moves.
const TELL: Duration = Duration::from_millis(20);

/// An arm with its clock.
#[derive(Debug)]
pub struct Held {
    arm: Mutex<Arm>,
    since: Instant,
}

impl Default for Held {
    fn default() -> Self {
        Self {
            arm: Mutex::new(Arm::at_rest(0)),
            since: Instant::now(),
        }
    }
}

impl Held {
    fn now_ns(&self) -> i64 {
        i64::try_from(self.since.elapsed().as_nanos()).unwrap_or(i64::MAX)
    }

    /// The arm as it is now.
    pub fn now(&self) -> MutexGuard<'_, Arm> {
        let mut arm = self.arm.lock().unwrap_or_else(PoisonError::into_inner);
        arm.look(self.now_ns());
        arm
    }

    /// Looks at the arm for ever. Each change is a line of the log: the milliseconds since 1970, the
    /// phase and the position of each joint. A safe state is a line also when the arm was enabled again
    /// before this looked.
    pub async fn keep(&self, log: PathBuf) -> Result<(), ArmError> {
        let mut to = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .map_err(|error| ArmError::File(log.clone(), error))?;
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut before = None;
        loop {
            tick.tick().await;
            let (rested, state) = {
                let mut arm = self.now();
                (arm.rested(), arm.state())
            };
            for state in rested.into_iter().chain([state]) {
                if before.as_ref() == Some(&state) {
                    continue;
                }
                write(&mut to, &state).map_err(|error| ArmError::File(log.clone(), error))?;
                before = Some(state);
            }
        }
    }
}

fn write(log: &mut File, state: &State) -> io::Result<()> {
    let phase = match state.phase() {
        Phase::Unspecified => "unknown",
        Phase::Settling => "settling",
        Phase::Safe => "safe",
        Phase::Enabled => "enabled",
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let mut line = format!("{} {phase}", now.unwrap_or_default().as_millis());
    for position in &state.positions {
        line.push_str(&format!(" {position:.4}"));
    }
    line.push('\n');
    log.write_all(line.as_bytes())
}

/// The first message of a session that has the arm.
pub fn hello() -> Result<Hello, ArmError> {
    Ok(Hello {
        contract: CONTRACT.to_owned(),
        program: env!("CARGO_PKG_NAME").to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        role: Role::Connection.into(),
        kinds: vec![package()?.version],
        features: Vec::new(),
    })
}

/// Has the arm take part in a body, as the one device of this connection, until the core is lost. The
/// arm is on its way to its safe state then.
pub async fn serve(session: Session, connection: &str, held: &Held) -> Result<(), ArmError> {
    let out = session.outbox();
    let (say, said) = unbounded_channel();
    let served = tokio::select! {
        served = listen(session, connection, held, say) => served,
        sent = pass_on(out, said) => sent.map_err(ArmError::from),
    };
    held.now().lose_core();
    served
}

/// Sends beside the reading, since a full queue would hold up a halt.
async fn pass_on(
    out: Outbox,
    mut said: UnboundedReceiver<plugin_to_core::Message>,
) -> Result<(), SessionError> {
    while let Some(message) = said.recv().await {
        out.send(message).await?;
    }
    Ok(())
}

struct Link<'a> {
    held: &'a Held,
    say: UnboundedSender<plugin_to_core::Message>,
}

async fn listen(
    mut session: Session,
    connection: &str,
    held: &Held,
    say: UnboundedSender<plugin_to_core::Message>,
) -> Result<(), ArmError> {
    let link = Link { held, say };
    link.say(plugin_to_core::Message::RegisterUnit(registration(
        &session, connection, held,
    )));
    let mut device = None;
    let mut told: Option<State> = None;
    let mut sequence = 0;
    let mut tick = interval(TELL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event? {
                // The cuts of the moves that stop came before.
                Event::Halt { epoch } | Event::Release { epoch, handed_over: true, .. } => {
                    held.now().settle();
                    session.halt_done(epoch).await?;
                }
                Event::Release { epoch, .. } => {
                    held.now().lose();
                    session.halt_done(epoch).await?;
                }
                Event::Act(action) => link.act(action),
                Event::Piece(piece) => link.take(piece, session.clock()),
                Event::Cut(Cut { repeat_key, sending, end }) => {
                    link.stop(Output { repeat_key, sending }, end);
                }
                Event::Message(core_to_plugin::Message::CancelSending(cancel)) => {
                    let end = End {
                        outcome: Outcome::Cancelled.into(),
                        reason: if cancel.halt { EndReason::Halt } else { EndReason::Cancel }.into(),
                        ..End::default()
                    };
                    let output = Output { repeat_key: cancel.repeat_key, sending: cancel.sending };
                    link.stop(output, end);
                }
                Event::Message(core_to_plugin::Message::UnitRegistered(registered)) => {
                    device = registered.device_numbers.first().copied();
                }
                Event::Message(core_to_plugin::Message::UnitRefused(refused)) => {
                    return Err(ArmError::Refused(refused.reason));
                }
                Event::Message(message) => link.forgets(message),
                // An event of a later version.
                _ => {}
            },
            _ = tick.tick() => {}
        }
        let (moves, state) = {
            let mut arm = held.now();
            (arm.told(), arm.state())
        };
        for one in moves {
            link.tell(one);
        }
        let Some(device_number) = device.filter(|_| told.as_ref() != Some(&state)) else {
            continue;
        };
        sequence += 1;
        let event = StreamEvent {
            device_number,
            stream: "state".to_owned(),
            sequence,
            happened_ns: session.clock().now_ns(),
            data: state.encode_to_vec().into(),
            ..StreamEvent::default()
        };
        told = Some(state);
        link.say(plugin_to_core::Message::StreamPiece(StreamPiece {
            event: Some(event),
        }));
    }
}

fn registration(session: &Session, connection: &str, held: &Held) -> RegisterUnit {
    RegisterUnit {
        unit: connection.to_owned(),
        identity: None,
        devices: vec![DeviceOffer {
            name: format!("{connection}.arm"),
            kind: session.kind(KIND),
            values: held.now().values().encode_to_vec().into(),
            limits: Some(DeviceLimits {
                watchdog_ms: u64::try_from(WATCHDOG.as_millis()).unwrap_or(u64::MAX),
                neutral: "each joint at rest, or where it was if it has no rest".to_owned(),
                must_rearm: true,
                max_ahead: MAX_AHEAD,
                ..DeviceLimits::default()
            }),
            ..DeviceOffer::default()
        }],
        reach: Reach::Elsewhere.into(),
    }
}

impl Link<'_> {
    /// Nobody listens any more when the session is over, and then nothing is to be said.
    fn say(&self, message: plugin_to_core::Message) {
        let _ = self.say.send(message);
    }

    fn report(&self, output: Output, report: Report) {
        self.say(plugin_to_core::Message::ActionReport(ActionReport {
            repeat_key: output.repeat_key,
            sending: output.sending,
            report: Some(report),
        }));
    }

    fn act(&self, action: Action) {
        let output = Output {
            repeat_key: action.repeat_key,
            sending: action.sending,
        };
        let failed = |message: &str, detail: Vec<u8>, position| End {
            outcome: Outcome::Failed.into(),
            reason: EndReason::Kind.into(),
            message: message.to_owned(),
            detail: detail.into(),
            position,
            ..End::default()
        };
        let mut arm = self.held.now();
        let end = match action.r#type.as_str() {
            "enable" if arm.enable() => End {
                outcome: Outcome::Done.into(),
                ..End::default()
            },
            "enable" => {
                let detail = EnableFailure {}.encode_to_vec();
                failed("the arm is not in its safe state yet", detail, None)
            }
            // The receiver lets no type through that the kind has not, so this is `move`.
            _ => match arm.open(output.clone()) {
                Ok(()) => return,
                Err(failure) => failed("the arm takes no move", failure.encode_to_vec(), Some(0)),
            },
        };
        drop(arm);
        self.report(output, Report::Ended(end));
    }

    fn take(&self, piece: Piece, clock: Clock) {
        let output = Output {
            repeat_key: piece.repeat_key,
            sending: piece.sending,
        };
        let mut targets = Targets::decode(piece.data).unwrap_or_default().targets;
        if piece.next_position - piece.position != targets.len() as u64 {
            let end = End {
                outcome: Outcome::Failed.into(),
                reason: EndReason::Invalid.into(),
                message: "the piece has another number of targets than its positions say"
                    .to_owned(),
                ..End::default()
            };
            return self.stop(output, end);
        }
        let mut arm = self.held.now();
        let ahead_ns = clock.now_ns() - self.held.now_ns();
        for target in &mut targets {
            target.at_ns = target.at_ns.saturating_sub(ahead_ns);
        }
        let Err(failed) = arm.take(&output, targets, piece.last) else {
            return;
        };
        drop(arm);
        let end = End {
            outcome: Outcome::Failed.into(),
            reason: EndReason::Kind.into(),
            message: "the arm does not go to a target".to_owned(),
            detail: failed.failure.encode_to_vec().into(),
            position: Some(failed.position),
            ..End::default()
        };
        self.report(output, Report::Ended(end));
    }

    /// Stops a move where it is. Of one that is over there is nothing to stop.
    fn stop(&self, output: Output, mut end: End) {
        end.position = self.held.now().stop(&output);
        if end.position.is_some() {
            self.report(output, Report::Ended(end));
        }
    }

    fn tell(&self, told: Told) {
        let (output, report) = match told {
            Told::Reached(output, position) => (output, Report::Reached(Reached { position })),
            Told::Done(output, position) => {
                let end = End {
                    outcome: Outcome::Done.into(),
                    position: Some(position),
                    ..End::default()
                };
                (output, Report::Ended(end))
            }
            Told::Starved(output, position) => {
                let end = End {
                    outcome: Outcome::Failed.into(),
                    reason: EndReason::Watchdog.into(),
                    message: "no target came for too long".to_owned(),
                    position: Some(position),
                    ..End::default()
                };
                (output, Report::Ended(end))
            }
        };
        self.report(output, report);
    }

    /// Answers what the core asks of a session before this one: nothing is known of it, since nothing
    /// is kept.
    fn forgets(&self, message: core_to_plugin::Message) {
        match message {
            core_to_plugin::Message::AskOpen(ask) => {
                for open in ask.sendings {
                    self.say(plugin_to_core::Message::OpenAnswer(OpenAnswer {
                        repeat_key: open.repeat_key,
                        sending: open.sending,
                        answer: Some(Answer::Unknown(Unknown {})),
                    }));
                }
            }
            core_to_plugin::Message::ForgetActions(forget) => {
                self.say(plugin_to_core::Message::ActionsForgotten(
                    ActionsForgotten {
                        unit: forget.unit,
                        repeat_keys: forget.repeat_keys,
                    },
                ));
            }
            // The cuts of its moves came before.
            core_to_plugin::Message::EraseActions(erase) => {
                self.say(plugin_to_core::Message::ActionsErased(ActionsErased {
                    unit: erase.unit,
                    key_prefix: erase.key_prefix,
                }));
            }
            _ => {}
        }
    }
}
