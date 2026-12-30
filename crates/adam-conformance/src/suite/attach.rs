//! What a core does with devices that the host holds. The host's side is the one of the SDK, and what
//! the host says on it is played by hand.

use std::time::Duration;

use adam_contract::body::v1alpha1::{
    AttachHaltsRequest, AttachRequest, Attachment, HostConnection, KindPackage, Route, Spec,
    attach_halts_request, attach_request, plugin::Role as SpecRole,
};
use adam_contract::core::v1alpha1::{
    Device, DeviceLimits, End, EndReason, Outcome as Ended, Piece, StreamEvent, Trust,
};
use adam_contract::kind::Package;
use adam_contract::microphone::v1alpha1::{Format as Hears, Sound as Heard, Values as Microphone};
use adam_contract::plugin::v1alpha1::{
    CancelAction, DeviceOffer, HaltToCore, Hello, OpenSending, PluginToCore, Reach, Reached,
    RegisterUnit, RequestHalt, Role, SendAction, SendPiece, StreamPiece, TakePiece,
    action_report::Report, core_to_plugin::Message as FromCore, halt_to_core, halt_to_plugin,
    plugin_to_core::Message as ToCore,
};
use adam_contract::speaker::v1alpha1::{Format, Play, Sound, Values as Speaker};
use adam_sdk::attach::{Attached, Ending, attach};
use adam_sdk::session::{CONTRACT, Session};
use prost::Message;
use tokio_stream::StreamExt as _;
use tonic::{Code, Status};

use crate::suite::body::{ARM, BRAIN, Mind, Place, Side};
use crate::suite::core::{arm, is};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

pub(super) const CALL: &str = "call";
pub(super) const SPEAKER: &str = "call.speaker";
const MICROPHONE: &str = "call.microphone";
const MARK: &str = "the-mark-of-the-call";
/// Longer than the 10 s in which the two calls have to come.
const PATIENCE: Duration = Duration::from_secs(20);
const FORMAT: Format = Format {
    rate: 24_000,
    channels: 1,
};

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new("a host attaches only a connection of the spec", unknown),
        Check::new("a body without a spec takes no attachment", no_spec),
        Check::new("one call of an attachment alone is given up", alone),
        Check::new("a call begins with an open message", not_open),
        Check::new("a brain plays on a speaker of the host", plays),
        Check::new("a brain hears a microphone of the host", hears),
        Check::new("a cut and a halt reach a device of the host", stopped),
        Check::new("a host halts by its own call and not by a device", no_halt),
        Check::new("a newer attachment takes the place of the older", replaced),
        Check::new(
            "a sound that nobody can tell of ends when the host is back",
            back,
        ),
        Check::new("what a host says before it goes arrives", last_words),
        Check::new("one call that ends takes the other with it", half_gone),
        Check::new(
            "a change of the spec's kinds ends what a host attached",
            other_kinds,
        ),
        Check::new(
            "a device of the host goes with its place in the spec",
            removed,
        ),
        Check::new("a host that breaks the contract is let go", breaks),
    ]
}

/// A body whose host holds a speaker and a microphone.
async fn called(subject: Subject) -> Result<Place, Failure> {
    let place = Place::bare(subject).await?;
    place.configures(&spec(&place)?).await?;
    Ok(place)
}

fn spec(place: &Place) -> Result<Spec, Failure> {
    let mut spec = place.spec()?;
    spec.plugins
        .retain(|plugin| matches!(plugin.role, Some(SpecRole::Brain(_))));
    spec.host_connections = vec![HostConnection {
        name: CALL.to_owned(),
        trusted_streams: vec![format!("{MICROPHONE}/sound")],
        away_limit_ms: 60_000,
        reach: Reach::Elsewhere.into(),
    }];
    spec.routes = vec![Route {
        connection: CALL.to_owned(),
        brain: BRAIN.to_owned(),
        ..Route::default()
    }];
    Ok(spec)
}

/// An attachment, and where it is told why it is over.
pub(super) struct Held {
    pub(super) side: Side,
    over: Ending,
}

impl Held {
    async fn new(place: &Place, connection: &str) -> Result<Self, Failure> {
        // A gRPC connection for each of the two calls.
        let (main, halts) = (place.host().await?, place.host().await?);
        let Attached { main, halt, over } = attach(main, halts, connection)?;
        let side = Side::on(connection, "", main, halt)?;
        Ok(Self { side, over })
    }

    /// Attaches the two devices, and gives what the core asks.
    pub(super) async fn registered(place: &Place) -> Result<(Self, Vec<OpenSending>), Failure> {
        let held = Self::new(place, CALL).await?;
        let kinds = place.kinds.values().cloned().collect();
        held.side.greet(Role::Connection, kinds).await?;
        held.side.offer_as(CALL, devices(place), MARK);
        let answer = held.side.registered().await?;
        answer.map_err(|refusal| Failure(format!("the unit was refused: {refusal:?}")))?;
        let asked = held.side.asked().await?;
        Ok((held, asked))
    }

    /// As [`Held::registered`], with the session of the SDK in place of messages by hand.
    pub(super) async fn session(place: &Place) -> Result<Session, Failure> {
        let (main, halts) = (place.host().await?, place.host().await?);
        let Attached { main, halt, .. } = attach(main, halts, CALL)?;
        let packages = Package::common()?;
        let hello = Hello {
            contract: CONTRACT.to_owned(),
            program: "adam-conformance".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            role: Role::Connection.into(),
            kinds: packages.iter().map(|p| p.version.clone()).collect(),
            features: Vec::new(),
        };
        let session = Session::open(main, halt, hello, packages).await?;
        session
            .register(RegisterUnit {
                unit: CALL.to_owned(),
                devices: devices(place),
                reach: Reach::Elsewhere.into(),
                ..RegisterUnit::default()
            })
            .await?;
        Ok(session)
    }

    async fn over(self) -> Result<Status, Failure> {
        let over = tokio::time::timeout(PATIENCE, self.over.reason());
        over.await
            .map_err(|_| Failure("the attachment is not over".to_owned()))
    }

    async fn ends_with(self, code: Code) -> Outcome {
        let status = self.over().await?;
        ensure(status.code() == code, format!("it is over with {status:?}"))
    }
}

fn devices(place: &Place) -> Vec<DeviceOffer> {
    let kind = |name: &str| place.kinds.get(name).cloned();
    let speaker = Speaker {
        formats: vec![FORMAT],
    };
    let microphone = Microphone {
        format: Some(Hears {
            rate: 16_000,
            channels: 1,
        }),
    };
    vec![
        DeviceOffer {
            name: SPEAKER.to_owned(),
            kind: kind("adam.garam.sh/speaker/v1alpha1"),
            values: speaker.encode_to_vec().into(),
            limits: Some(DeviceLimits {
                max_ahead: 48_000,
                ..DeviceLimits::default()
            }),
            ..DeviceOffer::default()
        },
        DeviceOffer {
            name: MICROPHONE.to_owned(),
            kind: kind("adam.garam.sh/microphone/v1alpha1"),
            values: microphone.encode_to_vec().into(),
            ..DeviceOffer::default()
        },
    ]
}

/// A `play` that the host got.
struct Playing {
    place: Place,
    held: Held,
    mind: Mind,
    speaker: Device,
    key: String,
}

impl Playing {
    async fn new(subject: Subject) -> Result<Self, Failure> {
        let place = called(subject).await?;
        let (held, asked) = Held::registered(&place).await?;
        ensure(
            asked.is_empty(),
            format!("a new one is asked for {asked:?}"),
        )?;
        let mind = place.mind().await?;
        let speaker = mind.device(SPEAKER).await?;
        let key = mind.key("a");
        mind.sends(play(&mind, &speaker, &key)).await?;
        let act = held.side.act().await?.envelope.unwrap_or_default();
        ensure(act.repeat_key == key, "another action came")?;
        Ok(Self {
            place,
            held,
            mind,
            speaker,
            key,
        })
    }

    async fn piece(&self, from: u64, to: u64, last: bool) -> Outcome {
        let piece = piece(from, to, last)?;
        self.mind.side.tell(ToCore::SendPiece(SendPiece {
            repeat_key: self.key.clone(),
            piece: Some(piece.clone()),
        }));
        let took = self
            .held
            .side
            .hears("a piece", |message| match message {
                FromCore::TakePiece(take) => Some(take.clone()),
                _ => None,
            })
            .await?;
        let wanted = TakePiece {
            repeat_key: self.key.clone(),
            sending: 1,
            piece: Some(piece),
        };
        ensure(took == wanted, "another piece came")
    }

    /// The host says how much was heard, and the brain hears of it.
    async fn reaches(&self, position: u64) -> Outcome {
        let reached = Report::Reached(Reached { position });
        self.held.side.report(&self.key, 1, reached);
        self.mind
            .side
            .hears("how much is heard", |message| match message {
                FromCore::OutputReached(reached) if reached.repeat_key == self.key => {
                    (reached.position == position).then_some(())
                }
                _ => None,
            })
            .await
    }

    /// The host says how it ended there, and the brain hears it.
    async fn ends(&self, end: End) -> Outcome {
        self.held
            .side
            .report(&self.key, 1, Report::Ended(end.clone()));
        let told = self.mind.end_of(&self.key).await?;
        is(&told, end.outcome(), end.reason())?;
        ensure(
            told.position == end.position,
            format!("it ended at {:?}", told.position),
        )
    }
}

/// Opens a sound on the speaker.
pub(super) fn play(mind: &Mind, speaker: &Device, key: &str) -> SendAction {
    let play = Play {
        format: Some(FORMAT),
    };
    mind.action_of(speaker, key, "play", &play)
}

/// A piece of that sound.
pub(super) fn piece(from: u64, to: u64, last: bool) -> Result<Piece, Failure> {
    let samples = vec![7; usize::try_from(to - from)? * 2];
    let sound = Sound {
        samples: samples.into(),
    };
    Ok(Piece {
        position: from,
        next_position: to,
        data: sound.encode_to_vec().into(),
        last,
    })
}

pub(super) fn at(outcome: Ended, reason: EndReason, position: u64) -> End {
    End {
        outcome: outcome.into(),
        reason: reason.into(),
        position: Some(position),
        ..End::default()
    }
}

async fn unknown(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    for name in ["nobody", BRAIN] {
        let held = Held::new(&place, name).await?;
        held.ends_with(Code::FailedPrecondition).await?;
    }
    // Its neighbours had no harm.
    Held::registered(&place).await.map(drop)
}

async fn no_spec(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let held = Held::new(&place, CALL).await?;
    held.ends_with(Code::Unavailable).await?;
    place.configures(&spec(&place)?).await?;
    Held::registered(&place).await.map(drop)
}

/// The end of an answer in which nothing comes before it.
async fn end_of<A>(mut answers: tonic::Streaming<A>) -> Result<Status, Failure> {
    match tokio::time::timeout(PATIENCE, answers.message()).await {
        Ok(Err(status)) => Ok(status),
        Ok(Ok(_)) => Err(Failure("it was answered".to_owned())),
        Err(_) => Err(Failure("the call is not over".to_owned())),
    }
}

fn open() -> Attachment {
    Attachment {
        connection: CALL.to_owned(),
        attachment: "0123456789abcdef".to_owned(),
    }
}

async fn alone(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    let request = AttachRequest {
        message: Some(attach_request::Message::Open(open())),
    };
    let stays = tokio_stream::once(request).chain(tokio_stream::pending());
    let answers = place.host().await?.attach(stays).await?.into_inner();
    let status = end_of(answers).await?;
    ensure(
        status.code() == Code::Aborted,
        format!("the call is over with {status:?}"),
    )
}

async fn not_open(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    let request = AttachRequest {
        message: Some(attach_request::Message::FromConnection(
            PluginToCore::default(),
        )),
    };
    let stays = tokio_stream::once(request).chain(tokio_stream::pending());
    let answers = place.host().await?.attach(stays).await?.into_inner();
    let main = end_of(answers).await?;
    let request = AttachHaltsRequest {
        message: Some(attach_halts_request::Message::Open(Attachment {
            attachment: "short".to_owned(),
            ..open()
        })),
    };
    let stays = tokio_stream::once(request).chain(tokio_stream::pending());
    let answers = place.host().await?.attach_halts(stays).await?.into_inner();
    let halts = end_of(answers).await?;
    for status in [main, halts] {
        ensure(
            status.code() == Code::InvalidArgument,
            format!("a call is over with {status:?}"),
        )?;
    }
    Ok(())
}

async fn plays(subject: Subject) -> Outcome {
    let playing = Playing::new(subject).await?;
    playing.piece(0, 2400, false).await?;
    playing.reaches(1200).await?;
    playing.piece(2400, 4800, true).await?;
    playing
        .ends(at(Ended::Done, EndReason::Unspecified, 4800))
        .await
}

async fn hears(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    let (held, _) = Held::registered(&place).await?;
    let mind = place.mind().await?;
    let microphone = mind.device(MICROPHONE).await?;
    let sound = Heard {
        position: 0,
        samples: vec![1; 640].into(),
    };
    let event = StreamEvent {
        device_number: microphone.number,
        stream: "sound".to_owned(),
        sequence: 1,
        happened_ns: 5,
        data: sound.encode_to_vec().into(),
        ..StreamEvent::default()
    };
    held.side.tell(ToCore::StreamPiece(StreamPiece {
        event: Some(event.clone()),
    }));
    let told = mind
        .side
        .hears("a piece of the sound", |message| match message {
            FromCore::StreamEvent(told) => Some(told.clone()),
            _ => None,
        })
        .await?;
    ensure(
        told.data == event.data && told.device_number == event.device_number,
        format!("the brain got {told:?}"),
    )?;
    ensure(
        told.trust() == Trust::Trusted,
        "a stream that the spec trusts is not trusted",
    )
}

async fn stopped(subject: Subject) -> Outcome {
    let playing = Playing::new(subject).await?;
    let side = &playing.held.side;
    playing.piece(0, 2400, false).await?;
    playing.mind.side.tell(ToCore::CancelAction(CancelAction {
        repeat_key: playing.key.clone(),
    }));
    side.halts
        .wait("a CutOff", |message| match &message.message {
            Some(halt_to_plugin::Message::CutOff(cut)) => {
                (cut.repeat_key == playing.key && cut.unit == CALL).then_some(())
            }
            _ => None,
        })
        .await?;
    ensure(!side.stop_of(&playing.key).await?, "it is told as a halt")?;
    playing
        .ends(at(Ended::Cancelled, EndReason::Cancel, 100))
        .await?;
    let number = playing.place.halt().await?;
    side.halts
        .wait("a Halt", |message| match &message.message {
            Some(halt_to_plugin::Message::Halt(_)) => Some(()),
            _ => None,
        })
        .await?;
    ensure(!playing.place.resume(number).await?, "it is still halted")
}

async fn no_halt(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    let (held, _) = Held::registered(&place).await?;
    held.side.tell_halt(HaltToCore {
        message: Some(halt_to_core::Message::RequestHalt(RequestHalt {
            reason: "the call asks".to_owned(),
        })),
    });
    // Nothing answers it, so it gets time to be read.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let halt = place.status().await?.halt.unwrap_or_default();
    ensure(!halt.halted, format!("the body is halted: {halt:?}"))?;
    // It is still attached.
    place.mind().await?.device(SPEAKER).await.map(drop)
}

async fn replaced(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    let (older, _) = Held::registered(&place).await?;
    let (newer, _) = Held::registered(&place).await?;
    older.ends_with(Code::Aborted).await?;
    let mind = place.mind().await?;
    let speaker = mind.device(SPEAKER).await?;
    let key = mind.key("a");
    let play = Play {
        format: Some(FORMAT),
    };
    mind.sends(mind.action_of(&speaker, &key, "play", &play))
        .await?;
    newer.side.act().await.map(drop)
}

async fn back(subject: Subject) -> Outcome {
    let playing = Playing::new(subject).await?;
    playing.piece(0, 2400, false).await?;
    playing.reaches(1200).await?;
    playing.held.side.hang_up();
    playing.place.gone(SPEAKER).await?;
    // A speaker has nothing in which the end of a sound could be looked up.
    let (_back, asked) = Held::registered(&playing.place).await?;
    ensure(asked.is_empty(), format!("it asks for {asked:?}"))?;
    let end = playing.mind.end_of(&playing.key).await?;
    is(&end, Ended::Uncertain, EndReason::NoLookup)?;
    ensure(
        end.position == Some(1200),
        format!("it ended at {:?}", end.position),
    )?;
    let now = playing.mind.device_after(&playing.speaker).await?;
    ensure(
        now.name == SPEAKER,
        format!("the device has the name {}", now.name),
    )
}

async fn last_words(subject: Subject) -> Outcome {
    let playing = Playing::new(subject).await?;
    playing.piece(0, 2400, true).await?;
    let key = &playing.key;
    let side = &playing.held.side;
    for position in 1..=2000 {
        side.report(key, 1, Report::Reached(Reached { position }));
    }
    let end = at(Ended::Done, EndReason::Unspecified, 2400);
    side.report(key, 1, Report::Ended(end));
    side.takes_leave();
    let told = playing.mind.end_of(key).await?;
    is(&told, Ended::Done, EndReason::Unspecified)
}

async fn half_gone(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    let (mut main, mut halts) = (place.host().await?, place.host().await?);
    let request = AttachRequest {
        message: Some(attach_request::Message::Open(open())),
    };
    let stays = tokio_stream::once(request).chain(tokio_stream::pending());
    let request = AttachHaltsRequest {
        message: Some(attach_halts_request::Message::Open(open())),
    };
    // It ends as soon as both are there.
    let ends = tokio_stream::once(request);
    let (main, halts) = tokio::join!(main.attach(stays), halts.attach_halts(ends));
    drop(halts?);
    let status = end_of(main?.into_inner()).await?;
    ensure(
        status.code() == Code::Aborted,
        format!("the other call is over with {status:?}"),
    )
}

async fn other_kinds(subject: Subject) -> Outcome {
    let place = Place::bare(subject).await?;
    let common = spec(&place)?;
    let mut more = common.clone();
    more.kinds = vec![KindPackage {
        package: ARM.to_vec().into(),
    }];
    place.configures(&more).await?;
    let package = Package::parse(ARM)?;
    let held = Held::new(&place, CALL).await?;
    let kinds = vec![package.version.clone()];
    held.side.greet(Role::Connection, kinds).await?;
    let mut offer = arm(&package);
    for device in &mut offer {
        device.name = format!("{CALL}.arm");
    }
    held.side.offer_as(CALL, offer, MARK);
    let answer = held.side.registered().await?;
    answer.map_err(|refusal| Failure(format!("the unit was refused: {refusal:?}")))?;
    // The kind of its device is gone from the spec.
    place.configures(&common).await?;
    held.ends_with(Code::Aborted).await?;
    Held::registered(&place).await.map(drop)
}

async fn removed(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    let (held, _) = Held::registered(&place).await?;
    let mut without = spec(&place)?;
    without.host_connections.clear();
    without.routes.clear();
    let now = place.status().await?.revision;
    place.configure(without.encode_to_vec(), now).await?;
    held.ends_with(Code::Aborted).await?;
    let held = Held::new(&place, CALL).await?;
    held.ends_with(Code::FailedPrecondition).await
}

async fn breaks(subject: Subject) -> Outcome {
    let place = called(subject).await?;
    let (held, _) = Held::registered(&place).await?;
    // A message of a brain.
    held.side.tell(ToCore::CancelAction(CancelAction {
        repeat_key: "none".to_owned(),
    }));
    held.ends_with(Code::Aborted).await?;
    Held::registered(&place).await.map(drop)
}
