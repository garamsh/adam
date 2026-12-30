//! What a core does with an output that flows. The kind is the arm's, whose `follow` takes targets.

use adam_contract::body::v1alpha1::{Brain, KindPackage, Plugin, plugin::Role as SpecRole};
use adam_contract::core::v1alpha1::{
    Device, DeviceLimits, End, EndReason, Outcome as Ended, Piece,
};
use adam_contract::kind::Package;
use adam_contract::launcher::v1alpha1::core_to_launcher::Request;
use adam_contract::plugin::v1alpha1::{
    CancelAction, DeviceOffer, NotStarted, Reached, Role, SendPiece, TakePiece, UnitRefusal,
    Unknown, action_report::Report, action_state::State, core_to_plugin::Message as FromCore,
    halt_to_plugin, open_answer::Answer, plugin_to_core::Message as ToCore,
};

use prost::Message;

use crate::suite::body::{ARM as PACKAGE, DESK, Mind, Place, Side};
use crate::suite::core::{arm, done, is, with_arm};
use crate::suite::rules::all_kinds;
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

const MARK: &str = "the-mark-of-the-arm";
const ARM: &str = "desk.arm";
/// How far ahead the arm says it takes targets.
pub(super) const MAX_AHEAD: u64 = 10;

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new("the pieces of an output come in order, with its end", flows),
        Check::new("a piece too far ahead is refused, and none else", too_far),
        Check::new("what a connection has to apply is bounded", bounded),
        Check::new(
            "room for a refused piece is told after the refusal",
            room_after_the_refusal,
        ),
        Check::new(
            "an output that never started takes no room of the next",
            never_started,
        ),
        Check::new("a piece out of its place is refused", out_of_place),
        Check::new("a cut goes ahead of all else", cut),
        Check::new("a piece after the cut is not passed on", after_a_cut),
        Check::new("a halt ends the pieces", halted),
        Check::new(
            "an end without a position gets the last that was told",
            placed,
        ),
        Check::new("more is applied than was sent: ends the plugin", |s| {
            impossible(s, Report::Reached(Reached { position: 6 }))
        }),
        Check::new("an end beyond what was sent ends the plugin", |s| {
            impossible(s, Report::Ended(cancelled(EndReason::Cancel, 6)))
        }),
        Check::new(
            "an end whose outcome its reason does not have ends the plugin",
            |s| {
                let mut end = cancelled(EndReason::SenderGone, 5);
                end.set_outcome(Ended::Done);
                impossible(s, Report::Ended(end))
            },
        ),
        Check::new("an output whose brain is gone is released", sender_gone),
        Check::new(
            "an output that nobody can tell of ends where it was last told",
            uncertain,
        ),
        Check::new("an output does not flow on after the core", core_gone),
        Check::new("a brain sends pieces only of its own outputs", other_brain),
        Check::new("a limit that does not fit the kind is refused", limits),
    ]
}

/// A brain, and the connection that got its `follow`.
pub(super) struct Flow {
    pub(super) place: Place,
    pub(super) desk: Side,
    pub(super) mind: Mind,
    pub(super) device: Device,
    pub(super) key: String,
}

impl Flow {
    pub(super) async fn open(subject: Subject) -> Result<Self, Failure> {
        let (place, desk, package) = with_arm(subject).await?;
        let mind = Self::registered(&desk, &package, &place).await?;
        let device = mind.device(ARM).await?;
        let key = mind.key("a");
        let flow = Self {
            place,
            desk,
            mind,
            device,
            key,
        };
        flow.mind
            .sends(
                flow.mind
                    .action_of(&flow.device, &flow.key, "follow", &step()),
            )
            .await?;
        let act = flow.desk.act().await?.envelope.unwrap_or_default();
        ensure(act.repeat_key == flow.key, "another action came")?;
        Ok(flow)
    }

    async fn registered(desk: &Side, package: &Package, place: &Place) -> Result<Mind, Failure> {
        desk.offer(arm(package), MARK);
        let answer = desk.registered().await?;
        answer.map_err(|refusal| Failure(format!("the arm was refused: {refusal:?}")))?;
        desk.asked().await?;
        place.mind().await
    }

    /// The connection dies and is there again. The core asks it about the output.
    pub(super) async fn desk_again(&mut self) -> Outcome {
        self.place.lose(&self.desk);
        self.next_desk().await
    }

    async fn next_desk(&mut self) -> Outcome {
        let package = Package::parse(PACKAGE)?;
        self.desk = self.place.side(DESK).await?;
        let kinds = vec![package.version.clone()];
        self.desk.greet(Role::Connection, kinds).await?;
        self.arm_again().await
    }

    /// The connection registers the arm once more. The core asks it about the output.
    pub(super) async fn arm_again(&self) -> Outcome {
        self.desk.offer(arm(&Package::parse(PACKAGE)?), MARK);
        let answer = self.desk.registered().await?;
        answer.map_err(|refusal| Failure(format!("the arm was refused: {refusal:?}")))?;
        let asked = self.desk.asked().await?;
        ensure(
            matches!(asked.as_slice(), [one] if one.repeat_key == self.key),
            format!("it asks for {asked:?}"),
        )
    }

    /// The brain sends the targets from here to there.
    pub(super) fn send(&self, from: u64, to: u64, last: bool) {
        send_of(&self.mind, &self.key, targets(from, to, last));
    }

    /// The connection gets exactly this piece next.
    pub(super) async fn takes(&self, from: u64, to: u64, last: bool) -> Outcome {
        let take = self.desk.hears("a piece", piece_in).await?;
        let wanted = TakePiece {
            repeat_key: self.key.clone(),
            sending: 1,
            piece: Some(targets(from, to, last)),
        };
        ensure(take == wanted, format!("the connection got {take:?}"))
    }

    /// The brain is told that a piece did not pass, and where the next has to begin.
    async fn refused(&self, next: u64) -> Outcome {
        self.refused_of(&self.key, next).await
    }

    async fn refused_of(&self, key: &str, next: u64) -> Outcome {
        let refused = self
            .mind
            .side
            .hears("a refusal of a piece", |message| match message {
                FromCore::PieceRefused(refused) => Some(refused.clone()),
                _ => None,
            })
            .await?;
        ensure(
            refused.repeat_key == key && refused.position == next && !refused.reason.is_empty(),
            format!("it is {refused:?}"),
        )
    }

    /// The connection says that so much is applied, and the brain hears it.
    async fn applies(&self, position: u64) -> Outcome {
        self.desk
            .report(&self.key, 1, Report::Reached(Reached { position }));
        self.hears_reached(&self.key, position).await
    }

    async fn hears_reached(&self, key: &str, position: u64) -> Outcome {
        self.mind
            .side
            .hears(
                &format!("that {position} is applied"),
                |message| match message {
                    FromCore::OutputReached(reached)
                        if reached.repeat_key == key && reached.position == position =>
                    {
                        Some(())
                    }
                    _ => None,
                },
            )
            .await
    }

    /// Shows with an action sent after them that no piece waits on its way to the connection.
    async fn no_piece_came(&self) -> Outcome {
        let device = self
            .place
            .status()
            .await?
            .units
            .into_iter()
            .flat_map(|unit| unit.devices)
            .find(|device| device.name == ARM)
            .ok_or("the arm is gone")?;
        let key = self.mind.key("after");
        self.mind
            .sends(self.mind.action_of(&device, &key, "follow", &step()))
            .await?;
        self.desk
            .hears("the action after it", |message| match message {
                FromCore::Act(act) => act
                    .envelope
                    .as_ref()
                    .is_some_and(|envelope| envelope.repeat_key == key)
                    .then_some(()),
                _ => None,
            })
            .await?;
        let piece = self
            .desk
            .mail
            .take(|message| piece_in(message.message.as_ref()?));
        ensure(piece.is_none(), format!("the connection got {piece:?}"))
    }

    fn cancels(&self) {
        self.mind.side.tell(ToCore::CancelAction(CancelAction {
            repeat_key: self.key.clone(),
        }));
    }

    /// The end that the connection reports is the one that the brain gets.
    pub(super) async fn ends(&self, end: End) -> Outcome {
        self.desk.report(&self.key, 1, Report::Ended(end.clone()));
        let told = self.mind.end_of(&self.key).await?;
        is(&told, end.outcome(), end.reason())?;
        ensure(
            told.position == end.position,
            format!("it ended at {:?}", told.position),
        )
    }
}

/// The arguments of `follow`, as far as the checks fill them in.
#[derive(Clone, PartialEq, Message)]
pub(super) struct Follow {
    #[prost(uint32, tag = "1")]
    step: u32,
}

/// The piece of `follow`.
#[derive(Clone, PartialEq, Message)]
struct Targets {
    #[prost(int32, repeated, tag = "1")]
    angles: Vec<i32>,
}

pub(super) fn step() -> Follow {
    Follow { step: 20 }
}

/// The piece with the targets from here to there. One that would go back holds none.
fn targets(from: u64, to: u64, last: bool) -> Piece {
    let angles = (from..to).filter_map(|angle| angle.try_into().ok());
    let targets = Targets {
        angles: angles.collect(),
    };
    Piece {
        position: from,
        next_position: to,
        data: targets.encode_to_vec().into(),
        last,
    }
}

fn send_of(mind: &Mind, key: &str, piece: Piece) {
    mind.side.tell(ToCore::SendPiece(SendPiece {
        repeat_key: key.to_owned(),
        piece: Some(piece),
    }));
}

fn piece_in(message: &FromCore) -> Option<TakePiece> {
    match message {
        FromCore::TakePiece(take) => Some(take.clone()),
        _ => None,
    }
}

pub(super) fn cancelled(reason: EndReason, position: u64) -> End {
    End {
        outcome: Ended::Cancelled.into(),
        reason: reason.into(),
        position: Some(position),
        ..End::default()
    }
}

async fn flows(subject: Subject) -> Outcome {
    let (place, desk, package) = with_arm(subject).await?;
    let mind = Flow::registered(&desk, &package, &place).await?;
    let device = mind.device(ARM).await?;
    let key = mind.key("a");
    // The first pieces are sent right behind the action.
    mind.side.tell(ToCore::SendAction(mind.action_of(
        &device,
        &key,
        "follow",
        &step(),
    )));
    let flow = Flow {
        place,
        desk,
        mind,
        device,
        key,
    };
    flow.send(0, 4, false);
    flow.send(4, 10, false);
    let first = flow
        .desk
        .hears("the action or a piece of it", |message| match message {
            FromCore::Act(_) => Some(true),
            FromCore::TakePiece(_) => Some(false),
            _ => None,
        })
        .await?;
    ensure(first, "a piece came before its action")?;
    flow.takes(0, 4, false).await?;
    flow.takes(4, 10, false).await?;
    flow.applies(4).await?;
    flow.send(10, 14, true);
    flow.takes(10, 14, true).await?;
    flow.applies(10).await?;
    flow.ends(End {
        position: Some(14),
        ..done()
    })
    .await
}

async fn too_far(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    flow.send(0, MAX_AHEAD + 1, false);
    flow.refused(0).await?;
    flow.send(0, MAX_AHEAD, false);
    flow.takes(0, MAX_AHEAD, false).await?;
    flow.send(MAX_AHEAD, MAX_AHEAD + 1, false);
    flow.refused(MAX_AHEAD).await?;
    flow.applies(1).await?;
    flow.send(MAX_AHEAD, MAX_AHEAD + 1, false);
    flow.takes(MAX_AHEAD, MAX_AHEAD + 1, false).await
}

/// A piece of 1 MiB, of which seven fit.
fn large(position: u64) -> Piece {
    piece_with(position, 1024 * 1024)
}

/// Any eight of these in a row fill the 8 MiB that a connection may have to apply.
fn eighth(position: u64) -> Piece {
    let less = if position % 8 == 7 { 8 * 256 } else { 0 };
    piece_with(position, 1024 * 1024 - less)
}

fn piece_with(position: u64, bytes: usize) -> Piece {
    Piece {
        position,
        next_position: position + 1,
        data: vec![0; bytes].into(),
        last: false,
    }
}

/// Two outputs of one connection share the room.
async fn bounded(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    let other = flow.mind.key("b");
    let action = flow.mind.action_of(&flow.device, &other, "follow", &step());
    flow.mind.sends(action).await?;
    for position in 0..7 {
        send_of(&flow.mind, &flow.key, large(position));
    }
    send_of(&flow.mind, &other, large(0));
    flow.refused_of(&other, 0).await?;
    send_of(&flow.mind, &flow.key, large(7));
    flow.refused(7).await?;
    let mut taken = Vec::new();
    for _ in 0..7 {
        taken.push(flow.desk.hears("a piece", piece_in).await?.repeat_key);
    }
    // What one has applied makes room for the other, which is told.
    flow.applies(1).await?;
    flow.hears_reached(&other, 0).await?;
    send_of(&flow.mind, &other, large(0));
    send_of(&flow.mind, &flow.key, large(7));
    flow.refused(7).await?;
    taken.push(flow.desk.hears("a piece", piece_in).await?.repeat_key);
    ensure(
        taken.iter().filter(|key| **key == other).count() == 1,
        format!("the connection got pieces of {taken:?}"),
    )
}

/// How often a refusal and the room for its piece come close together. A core that tells them in the wrong
/// order now and then is found.
const ROUNDS: u64 = 40;
/// How often each piece without room is sent, so that the refusals still wait when there is room.
const TIMES: u64 = 6;

/// A brain that waits for room after its refusal hears of it, however close the two are.
async fn room_after_the_refusal(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    let other = flow.mind.key("b");
    let action = flow.mind.action_of(&flow.device, &other, "follow", &step());
    flow.mind.sends(action).await?;
    let taken = || flow.desk.hears("a piece", piece_in);
    for position in 0..8 {
        send_of(&flow.mind, &flow.key, eighth(position));
        taken().await?;
    }
    for round in 0..ROUNDS {
        for _ in 0..TIMES {
            send_of(&flow.mind, &other, piece_with(round, 1));
        }
        let position = round + 1;
        flow.desk
            .report(&flow.key, 1, Report::Reached(Reached { position }));
        // The room can also be there before the last of them.
        let mut refused = 0;
        tokio::select! {
            passed = taken() => {
                passed?;
                while refused < TIMES - 1 {
                    flow.mind.side.hears("a refusal", |told| refusal_of(told, &other)).await?;
                    refused += 1;
                }
            }
            told = room_after_all(&flow.mind.side, &other, &mut refused) => {
                told?;
                send_of(&flow.mind, &other, piece_with(round, 1));
                taken().await?;
            }
        }
        flow.desk
            .report(&other, 1, Report::Reached(Reached { position }));
        flow.hears_reached(&other, position).await?;
        send_of(&flow.mind, &flow.key, eighth(round + 8));
        taken().await?;
    }
    Ok(())
}

fn refusal_of(told: &FromCore, key: &str) -> Option<()> {
    matches!(told, FromCore::PieceRefused(told) if told.repeat_key == key).then_some(())
}

/// Reads what the brain is told in its order: each refusal, and room after the last.
async fn room_after_all(brain: &Side, key: &str, refused: &mut u64) -> Outcome {
    loop {
        let any = |message: &FromCore| Some(message.clone());
        let told = brain.hears("room after the refusals", any).await?;
        if refusal_of(&told, key).is_some() {
            *refused += 1;
        }
        let room = matches!(&told, FromCore::OutputReached(told) if told.repeat_key == key);
        if room && *refused == TIMES {
            return Ok(());
        }
    }
}

/// The connection starts again and says that it never began the output. Its pieces do not count for the
/// next one.
async fn never_started(subject: Subject) -> Outcome {
    let mut flow = Flow::open(subject).await?;
    for position in 0..8 {
        send_of(&flow.mind, &flow.key, eighth(position));
        flow.desk.hears("a piece", piece_in).await?;
    }
    flow.desk_again().await?;
    let not = Answer::NotStarted(NotStarted {});
    flow.desk.answer(&flow.key, 1, not);
    let other = flow.mind.key("b");
    let device = flow.mind.device_after(&flow.device).await?;
    let action = flow.mind.action_of(&device, &other, "follow", &step());
    flow.mind.sends(action).await?;
    send_of(&flow.mind, &other, eighth(0));
    let first = flow.desk.hears("a piece", piece_in);
    let first = first.await?.repeat_key;
    ensure(first == other, format!("a piece of {first} came"))
}

async fn out_of_place(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    flow.send(0, 2, false);
    flow.takes(0, 2, false).await?;
    // A gap, the same once more, one that holds nothing and is not the last, and one that goes back.
    for (from, to) in [(3, 4), (0, 2), (2, 2), (2, 1)] {
        flow.send(from, to, false);
        flow.refused(2).await?;
    }
    flow.send(2, 2, true);
    flow.takes(2, 2, true).await?;
    flow.send(2, 3, false);
    flow.refused(2).await
}

async fn cut(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    flow.send(0, 5, false);
    flow.takes(0, 5, false).await?;
    flow.cancels();
    let cut = flow
        .desk
        .halts
        .wait("a CutOff", |message| match &message.message {
            Some(halt_to_plugin::Message::CutOff(cut)) => Some(cut.clone()),
            _ => None,
        })
        .await?;
    ensure(
        cut.unit == DESK && cut.repeat_key == flow.key && cut.sending == 1,
        format!("it is {cut:?}"),
    )?;
    ensure(!flow.desk.stop_of(&flow.key).await?, "it is told as a halt")?;
    flow.ends(cancelled(EndReason::Cancel, 3)).await
}

async fn after_a_cut(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    flow.cancels();
    flow.send(0, 5, false);
    flow.no_piece_came().await
}

async fn halted(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    flow.send(0, 5, false);
    flow.takes(0, 5, false).await?;
    let number = flow.place.halt().await?;
    flow.send(5, 6, false);
    flow.ends(cancelled(EndReason::Halt, 2)).await?;
    flow.place.resume(number).await?;
    flow.no_piece_came().await
}

/// A receiver that does not know the device's number cannot know that it is an output.
async fn placed(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    flow.send(0, 5, false);
    flow.takes(0, 5, false).await?;
    flow.applies(3).await?;
    let gone = End {
        outcome: Ended::Gone.into(),
        ..End::default()
    };
    flow.desk.report(&flow.key, 1, Report::Ended(gone));
    let end = flow.mind.end_of(&flow.key).await?;
    ensure(
        end.outcome() == Ended::Gone && end.position == Some(3),
        format!("it is {end:?}"),
    )
}

async fn impossible(subject: Subject, report: Report) -> Outcome {
    let flow = Flow::open(subject).await?;
    flow.send(0, 5, false);
    flow.takes(0, 5, false).await?;
    flow.desk.report(&flow.key, 1, report);
    let instance = flow
        .place
        .asked
        .wait("an EndPlugin", |request| match request {
            Request::EndPlugin(end) if end.plugin == DESK => Some(end.instance.clone()),
            _ => None,
        })
        .await?;
    ensure(instance == flow.desk.instance, "another start was ended")
}

async fn sender_gone(subject: Subject) -> Outcome {
    let mut flow = Flow::open(subject).await?;
    flow.send(0, 5, false);
    flow.takes(0, 5, false).await?;
    flow.place.lose(&flow.mind.side);
    let release = flow
        .desk
        .halts
        .wait("a Release", |message| match &message.message {
            Some(halt_to_plugin::Message::Release(release)) => Some(release.clone()),
            _ => None,
        })
        .await?;
    ensure(
        release.device_numbers == [flow.device.number]
            && release.epoch > flow.device.epoch
            && !release.handed_over,
        format!("it is {release:?}"),
    )?;
    flow.mind = flow.place.mind().await?;
    // The next start of the brain does not take it up.
    flow.send(5, 6, false);
    flow.ends(cancelled(EndReason::SenderGone, 4)).await?;
    flow.no_piece_came().await
}

async fn uncertain(subject: Subject) -> Outcome {
    let mut flow = Flow::open(subject).await?;
    flow.send(0, 5, false);
    flow.takes(0, 5, false).await?;
    flow.applies(4).await?;
    flow.desk_again().await?;
    flow.desk.answer(&flow.key, 1, Answer::Unknown(Unknown {}));
    let end = flow.mind.end_of(&flow.key).await?;
    is(&end, Ended::Uncertain, EndReason::Unknown)?;
    ensure(
        end.position == Some(4),
        format!("it ended at {:?}", end.position),
    )
}

async fn core_gone(subject: Subject) -> Outcome {
    let mut flow = Flow::open(subject).await?;
    flow.send(0, 5, false);
    flow.takes(0, 5, false).await?;
    flow.place.restart().await?;
    flow.mind = flow.place.mind().await?;
    flow.next_desk().await?;
    flow.send(5, 6, false);
    let state = flow.mind.state_of(&flow.key).await?;
    ensure(
        matches!(state, State::NotKnownYet(_)),
        format!("before the connection has answered it is {state:?}"),
    )?;
    let end = cancelled(EndReason::SenderGone, 5);
    flow.desk.answer(&flow.key, 1, Answer::Ended(end));
    let end = flow.mind.end_of(&flow.key).await?;
    is(&end, Ended::Cancelled, EndReason::SenderGone)?;
    ensure(
        end.position == Some(5),
        format!("it ended at {:?}", end.position),
    )?;
    flow.no_piece_came().await
}

async fn other_brain(subject: Subject) -> Outcome {
    let flow = Flow::open(subject).await?;
    let mut spec = flow.place.spec()?;
    spec.kinds = vec![KindPackage {
        package: PACKAGE.to_vec().into(),
    }];
    let program = spec.plugins.first().and_then(|p| p.program.clone());
    spec.plugins.push(Plugin {
        name: "other".to_owned(),
        program,
        role: Some(SpecRole::Brain(Brain::default())),
        ..Plugin::default()
    });
    let revision = flow.place.status().await?.revision;
    flow.place.configure(spec.encode_to_vec(), revision).await?;
    let other = flow.place.mind_of("other").await?;
    send_of(&other, &flow.key, targets(0, 1, false));
    // What the core makes of a piece is over once it has answered for the next message.
    other.state_of(&other.key("none")).await?;
    flow.send(0, 2, false);
    flow.takes(0, 2, false).await
}

async fn limits(subject: Subject) -> Outcome {
    let again = subject.clone();
    let (place, desk, package) = with_arm(subject).await?;
    let without = arm(&package).into_iter().map(|offer| DeviceOffer {
        limits: None,
        ..offer
    });
    desk.offer(without.collect(), MARK);
    let answer = desk.registered().await?;
    ensure(
        answer == Err(UnitRefusal::Values),
        format!("the arm without a limit: {answer:?}"),
    )?;
    drop(place);
    let place = Place::new(again).await?;
    let desk = place.side(DESK).await?;
    desk.greet(Role::Connection, all_kinds(&place)).await?;
    let mut command = place.command();
    for offer in &mut command {
        offer.limits = Some(DeviceLimits {
            max_ahead: MAX_AHEAD,
            ..DeviceLimits::default()
        });
    }
    desk.offer(command, MARK);
    let answer = desk.registered().await?;
    ensure(
        answer == Err(UnitRefusal::Values),
        format!("a command with a limit for pieces: {answer:?}"),
    )
}
