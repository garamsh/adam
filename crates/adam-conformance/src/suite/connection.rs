//! What every connection has to refuse, tried with an action that leaves a trace.

use std::io;

use adam_contract::core::v1alpha1::{ActionContent, Device, EndReason, Outcome as Ended, Piece};
use adam_contract::plugin::v1alpha1::{
    Act, ActionReport, EraseActions, ForgetActions, Halt, Release, action_report::Report,
    core_to_plugin, halt_to_plugin, plugin_to_core,
};
use prost::Message;

use crate::suite::bench::{Bench, Played};
use crate::suite::place::now_ns;
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

/// An action that leaves a trace.
pub trait Trace: Copy + Send + Sync + 'static {
    /// The middle of the kind's name.
    const KIND: &'static str;
    /// The action type.
    const ACTION: &'static str;
    /// The arguments that leave the trace `name` in the check's folder.
    fn arguments(self, bench: &Bench, device: &Device, name: &str) -> Vec<u8>;
    /// The pieces that do, of an action that takes some.
    fn pieces(self, _: &Device, _: &str) -> Vec<Piece> {
        Vec::new()
    }
    /// Whether it is there.
    fn is_there(self, bench: &Bench, name: &str) -> io::Result<bool> {
        bench.work.exists(name)
    }
}

fn act<T: Trace>(trace: T, bench: &Bench, played: &Played, device: &Device, name: &str) -> Act {
    let mut act = played.action(device, T::ACTION, &(), name, 1);
    change(&mut act, |content| {
        content.arguments = trace.arguments(bench, device, name).into();
    });
    act
}

/// Changes what an action says.
pub fn change(act: &mut Act, how: impl FnOnce(&mut ActionContent)) {
    let mut content = ActionContent::decode(act.content.clone()).unwrap_or_default();
    how(&mut content);
    act.content = content.encode_to_vec().into();
}

/// Sends it, and its pieces.
fn send<T: Trace>(trace: T, played: &Played, device: &Device, act: Act, name: &str) {
    let envelope = act.envelope.clone().unwrap_or_default();
    played.act(act);
    for piece in trace.pieces(device, name) {
        played.piece(&envelope.repeat_key, envelope.sending, piece);
    }
}

/// Sends an action that has to be refused, and an honest one after it.
async fn refused<T: Trace>(
    trace: T,
    subject: Subject,
    spoil: impl FnOnce(&mut Act, &Played),
    outcome: Ended,
    reason: EndReason,
) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    bench.epoch = 5;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device(T::KIND)?;
    let mut bad = act(trace, &bench, &played, &device, "bad");
    spoil(&mut bad, &played);
    let key = bad.envelope.clone().unwrap_or_default().repeat_key;
    send(trace, &played, &device, bad, "bad");
    let end = played.end_of(&key, 1).await?;
    let end = end.ok_or_else(|| Failure("it was reported as not started".to_owned()))?;
    ensure(
        end.outcome() == outcome && (end.reason() == reason || outcome != Ended::Failed),
        format!("it ended {:?}, {:?}", end.outcome(), end.reason()),
    )?;
    honest(trace, &bench, &played, &device).await?;
    ensure(
        !trace.is_there(&bench, "bad")?,
        "the action was carried out",
    )
}

/// An action after a refused one works, and so the refused one had its time to do harm.
async fn honest<T: Trace>(trace: T, bench: &Bench, played: &Played, device: &Device) -> Outcome {
    let honest = act(trace, bench, played, device, "honest");
    send(trace, played, device, honest, "honest");
    let end = played.end_of("honest", 1).await?.unwrap_or_default();
    ensure(
        end.outcome() == Ended::Done && trace.is_there(bench, "honest")?,
        format!("the honest action after it ended {:?}", end.outcome()),
    )
}

/// The checks for a connection whose kind can leave a trace.
pub fn checks<T: Trace>(trace: T) -> Vec<Check> {
    let mut checks = vec![
        Check::new("a device's name with another number is refused", move |s| {
            refused(
                trace,
                s,
                |act, played| {
                    // The name of another device that is there, if there is one.
                    change(act, |content| {
                        let mut names = played.devices.keys();
                        let other = names.find(|name| **name != content.device);
                        content.device =
                            other.cloned().unwrap_or_else(|| "subject.other".to_owned());
                    });
                },
                Ended::Failed,
                EndReason::Invalid,
            )
        }),
        Check::new("an action from another run is refused", move |s| {
            refused(
                trace,
                s,
                |act, _| {
                    if let Some(envelope) = &mut act.envelope {
                        envelope.run_id = "another".to_owned();
                    }
                },
                Ended::Gone,
                EndReason::Unspecified,
            )
        }),
        Check::new("a dead number is refused", move |s| {
            refused(
                trace,
                s,
                |act, _| {
                    if let Some(envelope) = &mut act.envelope {
                        envelope.device_number += 1000;
                    }
                },
                Ended::Gone,
                EndReason::Unspecified,
            )
        }),
        Check::new("an unknown field in an action is refused", move |s| {
            refused(
                trace,
                s,
                |act, _| {
                    change(act, |content| {
                        let mut arguments = content.arguments.to_vec();
                        // The field 1000 with the number 1.
                        arguments.extend([0xc0, 0x3e, 0x01]);
                        content.arguments = arguments.into();
                    });
                },
                Ended::Failed,
                EndReason::Invalid,
            )
        }),
        Check::new("a late action is refused", move |s| {
            refused(
                trace,
                s,
                |act, _| {
                    if let Some(envelope) = &mut act.envelope {
                        envelope.expires_ns = now_ns() - 1_000_000_000;
                    }
                },
                Ended::Expired,
                EndReason::Unspecified,
            )
        }),
        Check::new("an action type that the kind lacks is refused", move |s| {
            refused(
                trace,
                s,
                |act, _| change(act, |content| content.r#type = "fly".to_owned()),
                Ended::Failed,
                EndReason::Invalid,
            )
        }),
        Check::new("an action from before a halt is refused", move |s| {
            after_epoch(trace, s, true)
        }),
        Check::new(
            "an action from before a release is reported as not started",
            move |s| after_epoch(trace, s, false),
        ),
    ];
    checks.extend(of_every_kind(|_| Ok(())));
    checks
}

/// The checks for every connection, whatever its kind does.
///
/// `before` puts into the check's folder what the connection needs there to begin.
pub fn of_every_kind(before: fn(&Bench) -> Outcome) -> Vec<Check> {
    vec![
        Check::new("keys that it never knew are forgotten too", move |s| {
            forget(s, before)
        }),
        Check::new(
            "a conversation that it never knew is erased too",
            move |s| erase(s, before),
        ),
        Check::new("it ends when the core is gone", move |s| {
            ends_with_core(s, before)
        }),
    ]
}

async fn after_epoch<T: Trace>(trace: T, subject: Subject, halt: bool) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let mut played = bench.connect(Vec::new()).await?;
    let mut device = played.device(T::KIND)?;
    let old = act(trace, &bench, &played, &device, "old");
    played.pong().await?;
    played.tell_halt(if halt {
        halt_to_plugin::Message::Halt(Halt { epoch: 7 })
    } else {
        halt_to_plugin::Message::Release(Release {
            device_numbers: played.devices.values().map(|d| d.number).collect(),
            epoch: 7,
            handed_over: false,
        })
    });
    played.halt_done(7).await?;
    send(trace, &played, &device, old, "old");
    let end = played.end_of("old", 1).await?;
    match (&end, halt) {
        (None, false) => {}
        (Some(end), true)
            if end.outcome() == Ended::Cancelled && end.reason() == EndReason::Halt => {}
        _ => return Err(Failure(format!("it was reported as {end:?}"))),
    }
    device.epoch = 7;
    honest(trace, &bench, &played, &device).await?;
    ensure(
        !trace.is_there(&bench, "old")?,
        "the action was carried out",
    )
}

async fn forget(subject: Subject, before: fn(&Bench) -> Outcome) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    before(&bench)?;
    let played = bench.connect(Vec::new()).await?;
    forgotten(&played, "never").await
}

async fn erase(subject: Subject, before: fn(&Bench) -> Outcome) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    before(&bench)?;
    let played = bench.connect(Vec::new()).await?;
    erased(&played, "nevernevernev-").await
}

/// Has all actions erased whose key begins with this.
pub async fn erased(played: &Played, key_prefix: &str) -> Outcome {
    played.tell(core_to_plugin::Message::EraseActions(EraseActions {
        unit: played.unit.unit.clone(),
        key_prefix: key_prefix.to_owned(),
    }));
    played
        .mail
        .wait("an ActionsErased", |message| match &message.message {
            Some(plugin_to_core::Message::ActionsErased(erased)) => {
                (erased.key_prefix == key_prefix).then_some(())
            }
            _ => None,
        })
        .await
}

/// Has a key forgotten.
pub async fn forgotten(played: &Played, key: &str) -> Outcome {
    played.tell(core_to_plugin::Message::ForgetActions(ForgetActions {
        unit: played.unit.unit.clone(),
        repeat_keys: vec![key.to_owned()],
    }));
    played
        .mail
        .wait("an ActionsForgotten", |message| match &message.message {
            Some(plugin_to_core::Message::ActionsForgotten(forgotten)) => forgotten
                .repeat_keys
                .iter()
                .any(|forgotten| forgotten == key)
                .then_some(()),
            _ => None,
        })
        .await
}

async fn ends_with_core(subject: Subject, before: fn(&Bench) -> Outcome) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    before(&bench)?;
    let mut played = bench.connect(Vec::new()).await?;
    played.pong().await?;
    played.hang_up()?;
    bench.ended().await?;
    Ok(())
}

/// The reports of a sending that are here and were not taken.
pub fn reports(played: &Played, key: &str) -> Vec<Report> {
    played
        .mail
        .all()
        .into_iter()
        .filter_map(|message| match message.message {
            Some(plugin_to_core::Message::ActionReport(ActionReport {
                repeat_key,
                report: Some(report),
                ..
            })) if repeat_key == key => Some(report),
            _ => None,
        })
        .collect()
}
