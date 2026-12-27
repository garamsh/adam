//! What the core costs on the way of an event: `cargo bench -p adam-core --bench speed`.
//!
//! The core is the program, the brain is empty, and the brain and the connection are played by
//! this process over the sockets of a plugin. Each number is taken where the connection sends and
//! receives, so it holds the two sockets of the way too.

#![cfg(target_os = "linux")]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    reason = "a measurement says what it found, and fails loudly"
)]

#[path = "../tests/fake_body/body.rs"]
mod body;
#[path = "../tests/fake_body/voice.rs"]
mod voice_unit;

use std::time::{Duration, Instant};

use adam_contract::core::v1alpha1::{ActionContent, DeviceLimits, End, Outcome};
use adam_contract::files::v1alpha1::Values as FilesValues;
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{
    ActionReport, CancelAction, DeviceOffer, HaltDone, Reach, RequestHalt, Role, SendAction,
    StreamPiece, action_report, core_to_plugin, halt_to_core, plugin_to_core,
};
use bytes::Bytes;
use prost::Message;

use body::{Body, Launcher, Plug, hello};
use voice_unit::{check, register, routed};

/// Time the core gets before a round, so that what the round before left to do is not measured.
const IDLE: Duration = Duration::from_millis(20);
/// Actions that wait for a connection that does not read, when the halt comes.
const QUEUED: usize = 1000;

struct World {
    _body: Body,
    _launcher: Launcher,
    brain: Plug,
    voice: Plug,
    run_id: String,
    prefix: String,
    /// The numbers of `voice.tools` and `voice.files`.
    tools: u64,
    files: u64,
    epoch: u64,
    sent: u64,
}

fn kind(named: &str) -> Package {
    Package::common()
        .unwrap()
        .into_iter()
        .find(|package| package.version.name.contains(named))
        .unwrap()
}

impl World {
    async fn start() -> Self {
        let mut spec = routed(0, Reach::InBox);
        spec.plugins[0].may_halt = true;
        let mut body = Body::new(&spec);
        body.start();
        let mut launcher = body.launcher().await;
        let [brain, voice] = launcher.start_both().await;
        let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));

        let mut said = hello(Role::Brain);
        said.kinds = vec![kind("/tools/").version, kind("/files/").version];
        brain.say(plugin_to_core::Message::Hello(said)).await;
        let mut run_id = String::new();
        let mut prefix = String::new();
        loop {
            match brain.told().await {
                core_to_plugin::Message::Welcome(welcome) => run_id = welcome.run_id,
                core_to_plugin::Message::BrainStart(start) => prefix = start.key_prefix,
                core_to_plugin::Message::CaughtUp(_) => break,
                _ => {}
            }
        }
        voice.hello().await;

        let plugin_to_core::Message::RegisterUnit(mut unit) = register(Reach::InBox) else {
            panic!("not a registration");
        };
        let folder = FilesValues {
            folder: "/work".to_owned(),
            ..FilesValues::default()
        };
        let offer = |name: &str, kind: Package, values: Vec<u8>| DeviceOffer {
            name: name.to_owned(),
            kind: Some(kind.version),
            values: values.into(),
            // Room for all that the last measurement leaves waiting.
            limits: Some(DeviceLimits {
                max_open_actions: u32::try_from(QUEUED).unwrap(),
                ..DeviceLimits::default()
            }),
            ..DeviceOffer::default()
        };
        unit.devices = vec![
            offer("voice.tools", kind("/tools/"), Vec::new()),
            offer("voice.files", kind("/files/"), folder.encode_to_vec()),
        ];
        voice.say(plugin_to_core::Message::RegisterUnit(unit)).await;
        check(&mut launcher, true).await;
        let core_to_plugin::Message::UnitRegistered(registered) = voice.told().await else {
            panic!("expected a registration");
        };
        let core_to_plugin::Message::AskOpen(_) = voice.told().await else {
            panic!("expected the question about open actions");
        };
        brain.devices().await;
        Self {
            _body: body,
            _launcher: launcher,
            brain,
            voice,
            run_id,
            prefix,
            tools: registered.device_numbers[0],
            files: registered.device_numbers[1],
            epoch: registered.epoch,
            sent: 0,
        }
    }

    /// An action of a type that needs no intent.
    fn list(&mut self) -> SendAction {
        self.sent += 1;
        SendAction {
            content: ActionContent {
                device: "voice.files".to_owned(),
                r#type: "list".to_owned(),
                arguments: Bytes::new(),
                observation: 0,
            }
            .encode_to_vec()
            .into(),
            run_id: self.run_id.clone(),
            device_number: self.files,
            epoch: self.epoch,
            valid_for_ms: 600_000,
            repeat_key: format!("{}{}", self.prefix, self.sent),
        }
    }

    /// The connection sends an event of a stream, and the brain gets it.
    async fn event(&mut self, sequence: u64) {
        let event = adam_contract::core::v1alpha1::StreamEvent {
            device_number: self.tools,
            stream: "tools".to_owned(),
            sequence,
            ..Default::default()
        };
        let piece = StreamPiece { event: Some(event) };
        self.voice
            .say(plugin_to_core::Message::StreamPiece(piece))
            .await;
        while !matches!(
            self.brain.told().await,
            core_to_plugin::Message::StreamEvent(_)
        ) {}
    }

    async fn act(&mut self) {
        while !matches!(self.voice.told().await, core_to_plugin::Message::Act(_)) {}
    }

    async fn end(&mut self, key: String) {
        let end = End {
            outcome: Outcome::Done.into(),
            ..End::default()
        };
        let report = ActionReport {
            repeat_key: key,
            sending: 1,
            report: Some(action_report::Report::Ended(end)),
        };
        self.voice
            .say(plugin_to_core::Message::ActionReport(report))
            .await;
        while !matches!(
            self.brain.told().await,
            core_to_plugin::Message::ActionEnd(_)
        ) {}
    }

    /// The event in, the empty brain's action out.
    async fn core_loop(&mut self, round: u64) -> Duration {
        let action = self.list();
        let key = action.repeat_key.clone();
        tokio::time::sleep(IDLE).await;
        let began = Instant::now();
        self.event(round).await;
        self.brain
            .say(plugin_to_core::Message::SendAction(action))
            .await;
        self.act().await;
        let took = began.elapsed();
        self.end(key).await;
        took
    }

    /// A new event, and the brain's cancel of what still runs.
    async fn stale(&mut self, round: u64) -> Duration {
        let action = self.list();
        let key = action.repeat_key.clone();
        self.brain
            .say(plugin_to_core::Message::SendAction(action))
            .await;
        self.act().await;
        tokio::time::sleep(IDLE).await;
        let began = Instant::now();
        self.event(round).await;
        let cancel = CancelAction {
            repeat_key: key.clone(),
        };
        self.brain
            .say(plugin_to_core::Message::CancelAction(cancel))
            .await;
        while !matches!(
            self.voice.told().await,
            core_to_plugin::Message::CancelSending(_)
        ) {}
        let took = began.elapsed();
        self.end(key).await;
        took
    }

    /// Reads what the core sends on the main sockets for this long. A halt is measured on the other
    /// socket, and a plugin that answers no ping meanwhile is ended.
    async fn read_for(&mut self, time: Duration) {
        let brain = async {
            loop {
                self.brain.told_at_any_time().await;
            }
        };
        let voice = async {
            loop {
                self.voice.told_at_any_time().await;
            }
        };
        let both = async { tokio::join!(brain, voice) };
        // The time is what ends it.
        let _: Result<((), ()), _> = tokio::time::timeout(time, both).await;
    }

    /// A plugin asks for a halt, and the connection has it.
    async fn halt(&mut self) -> Duration {
        let reason = "measured".to_owned();
        let request = halt_to_core::Message::RequestHalt(RequestHalt { reason });
        self.read_for(IDLE).await;
        let began = Instant::now();
        self.brain.say_on_halt(request).await;
        let epoch = self.voice.halted().await;
        let took = began.elapsed();
        for plug in [&mut self.voice, &mut self.brain] {
            if plug.name == "brain" {
                plug.halted().await;
            }
            let done = HaltDone {
                epoch,
                ..HaltDone::default()
            };
            plug.say_on_halt(halt_to_core::Message::HaltDone(done))
                .await;
        }
        took
    }
}

fn report(what: &str, mut took: Vec<Duration>) {
    took.sort_unstable();
    let at = |percent: usize| {
        let index = (took.len() - 1) * percent / 100;
        took[index].as_secs_f64() * 1000.0
    };
    println!(
        "{what}: p50 {:.3} ms, p99 {:.3} ms, {} rounds",
        at(50),
        at(99),
        took.len()
    );
}

async fn measure(rounds: u64) {
    let mut world = World::start().await;
    let mut took = Vec::new();
    for round in 0..rounds {
        took.push(world.core_loop(round).await);
    }
    report("core loop with an empty brain, no intent", took);

    let mut took = Vec::new();
    for round in rounds..rounds * 2 {
        took.push(world.stale(round).await);
    }
    report("new input to the cancel at the connection", took);

    let mut took = Vec::new();
    for _ in 0..rounds {
        took.push(world.halt().await);
    }
    report("halt, asked by a plugin, at the connection", took);
    drop(world);

    let mut took = Vec::new();
    for _ in 0..(rounds / 100).max(1) {
        let mut world = World::start().await;
        for _ in 0..QUEUED {
            let action = world.list();
            world
                .brain
                .say(plugin_to_core::Message::SendAction(action))
                .await;
        }
        // The core has read all of them once it has answered the last.
        let mut accepted = 0;
        while accepted < QUEUED {
            match world.brain.told().await {
                core_to_plugin::Message::ActionAccepted(_) => accepted += 1,
                core_to_plugin::Message::ActionRefused(refused) => panic!("{refused:?}"),
                _ => {}
            }
        }
        took.push(world.halt().await);
    }
    report("the same, behind 1,000 actions that were not read", took);
}

fn main() {
    // `cargo test --all-targets` runs a bench too, without this argument.
    if !std::env::args().any(|argument| argument == "--bench") {
        return;
    }
    let rounds = std::env::var("ADAM_SPEED_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(2000);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(measure(rounds));
}
