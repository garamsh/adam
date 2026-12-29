//! A brain, and a connection with the one unit `voice`, at a running core.

#![allow(dead_code, reason = "each test target uses a part of it")]

use adam_contract::body::v1alpha1::{Route, Spec, plugin};
use adam_contract::command::v1alpha1::Values;
use adam_contract::core::v1alpha1::{Device, DeviceLimits, KindVersion};
use adam_contract::kind::Package;
use adam_contract::launcher::v1alpha1::{UnitChecked, core_to_launcher, launcher_to_core};
use adam_contract::plugin::v1alpha1::{
    DeviceOffer, Hello, Reach, RegisterUnit, Role, StatePart, StateWrite, core_to_plugin,
    plugin_to_core, state_write,
};
use bytes::Bytes;
use prost::Message;
use tokio::time::timeout;

use crate::body::{Body, Launcher, Plug, WITHIN, hello, spec};

pub fn command_kind() -> KindVersion {
    Package::common()
        .unwrap()
        .into_iter()
        .map(|package| package.version)
        .find(|version| version.name.contains("/command/"))
        .unwrap()
}

/// [`spec`] with the voice routed to the brain.
pub fn routed(away_limit_ms: u64, reach: Reach) -> Spec {
    let mut spec = spec();
    spec.routes = vec![Route {
        connection: "voice".to_owned(),
        brain: "brain".to_owned(),
        ..Route::default()
    }];
    let Some(plugin::Role::Connection(voice)) = &mut spec.plugins[1].role else {
        panic!("not a connection");
    };
    voice.away_limit_ms = away_limit_ms;
    voice.reach = reach.into();
    spec
}

pub fn register(reach: Reach) -> plugin_to_core::Message {
    let offer = DeviceOffer {
        name: "voice.command".to_owned(),
        kind: Some(command_kind()),
        values: Values {
            os: "linux".to_owned(),
            ..Values::default()
        }
        .encode_to_vec()
        .into(),
        limits: Some(DeviceLimits {
            max_open_actions: 1,
            ..DeviceLimits::default()
        }),
        ..DeviceOffer::default()
    };
    plugin_to_core::Message::RegisterUnit(RegisterUnit {
        unit: "voice".to_owned(),
        identity: None,
        devices: vec![offer],
        reach: reach.into(),
    })
}

/// The brain says hello, and all that it is told up to `CaughtUp` comes back.
pub async fn caught_up(brain: &mut Plug) -> Vec<core_to_plugin::Message> {
    let mut said: Hello = hello(Role::Brain);
    said.kinds = vec![command_kind()];
    brain.say(plugin_to_core::Message::Hello(said)).await;
    let Some(core_to_plugin::Message::Welcome(_)) = brain.hear().await else {
        panic!("expected a welcome");
    };
    let mut told = Vec::new();
    loop {
        match brain.told().await {
            core_to_plugin::Message::CaughtUp(_) => return told,
            message => told.push(message),
        }
    }
}

impl Plug {
    /// The next message that is not a ping. Pings are answered.
    pub async fn told(&mut self) -> core_to_plugin::Message {
        timeout(WITHIN, self.told_at_any_time()).await.unwrap()
    }

    pub async fn told_at_any_time(&mut self) -> core_to_plugin::Message {
        loop {
            let Some(message) = self.hear().await else {
                panic!("the socket closed");
            };
            match message {
                core_to_plugin::Message::Ping(ping) => {
                    let pong = adam_contract::plugin::v1alpha1::Pong {
                        number: ping.number,
                    };
                    self.say(plugin_to_core::Message::Pong(pong)).await;
                }
                message => return message,
            }
        }
    }

    /// The devices of the units. The core's own `host.text` is left out.
    pub async fn devices(&mut self) -> Vec<Device> {
        let core_to_plugin::Message::DeviceList(list) = self.told().await else {
            panic!("expected the devices");
        };
        let mut devices = list.devices;
        devices.retain(|device| device.unit != "host");
        devices
    }

    pub async fn write(&mut self, what: state_write::What, data: &[u8], last: bool) {
        let write = StateWrite {
            what: Some(what),
            part: Some(StatePart {
                data: Bytes::copy_from_slice(data),
                last,
            }),
            ..StateWrite::default()
        };
        self.say(plugin_to_core::Message::StateWrite(write)).await;
    }
}

/// Takes the question about the unit and answers it. Returns the reach that was asked about.
pub async fn check(launcher: &mut Launcher, allowed: bool) -> Reach {
    let reach = asked(launcher).await;
    if allowed {
        allow(launcher, launcher.last, reach).await;
    } else {
        let refused = UnitChecked {
            allowed,
            reason: "no".to_owned(),
        };
        launcher
            .answer_last(launcher_to_core::Message::UnitChecked(refused))
            .await;
    }
    reach
}

/// Takes the question about the unit, and leaves it open.
pub async fn asked(launcher: &mut Launcher) -> Reach {
    let (core_to_launcher::Request::CheckUnit(asked), _) = launcher.next().await else {
        panic!("expected a question about a unit");
    };
    assert!(asked.unit.starts_with("voice"));
    asked.reach()
}

/// Answers the question of this id with yes, as the launcher does for a unit of this reach.
pub async fn allow(launcher: &mut Launcher, id: u64, reach: Reach) {
    let checked = UnitChecked {
        allowed: true,
        reason: String::new(),
    };
    let lock = (reach == Reach::ThisMachine).then(|| launcher.lock());
    launcher
        .answer_with(
            id,
            launcher_to_core::Message::UnitChecked(checked),
            lock.as_slice(),
        )
        .await;
}

/// The core running with both plugins welcomed; the brain has caught up.
pub async fn running(spec: &Spec) -> (Body, Launcher, Plug, Plug) {
    let mut body = Body::new(spec);
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));
    caught_up(&mut brain).await;
    voice.hello().await;
    (body, launcher, brain, voice)
}

/// Registers the unit and returns the number of its device.
pub async fn registered(launcher: &mut Launcher, voice: &mut Plug) -> u64 {
    registered_as(Reach::InBox, launcher, voice).await
}

/// The same, for a unit of this reach.
pub async fn registered_as(reach: Reach, launcher: &mut Launcher, voice: &mut Plug) -> u64 {
    voice.say(register(reach)).await;
    check(launcher, true).await;
    let core_to_plugin::Message::UnitRegistered(registered) = voice.told().await else {
        panic!("expected a registration");
    };
    let core_to_plugin::Message::AskOpen(ask) = voice.told().await else {
        panic!("expected the question about open actions");
    };
    assert!(ask.sendings.is_empty());
    registered.device_numbers[0]
}
