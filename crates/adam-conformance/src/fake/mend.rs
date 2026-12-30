//! Lets a fake take actions that it has to refuse. The check itself is the SDK's and cannot be switched
//! off, so this stands before it and mends the action.

use std::collections::BTreeMap;
use std::os::unix::net::UnixStream as StdUnixStream;

use adam_contract::command::v1alpha1::Start;
use adam_contract::core::v1alpha1::ActionContent;
use adam_contract::files::v1alpha1::Write;
use adam_contract::plugin::v1alpha1::{
    Act, CancelSending, CoreToPlugin, PluginToCore, core_to_plugin::Message as FromCore,
    plugin_to_core::Message as ToCore,
};
use adam_contract::speaker::v1alpha1::Play;
use adam_contract::tools::v1alpha1::Call;
use adam_sdk::channel::{ChannelError, channel};
use bytes::Bytes;
use prost::Message;
use tokio::net::UnixStream;

use crate::fake::{FakeError, Faults};

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "forgets-an-early-cut",
    "takes-any-epoch",
    "takes-any-name",
    "takes-any-run",
    "takes-late",
    "takes-unknown-fields",
];

/// The socket for the plugin: the core's own, or one behind the mender when a fault asks for it.
pub fn behind(core: StdUnixStream, faults: &Faults) -> Result<StdUnixStream, FakeError> {
    if !FAULTS.iter().any(|fault| faults.has(fault)) {
        return Ok(core);
    }
    let (ours, plugin) = StdUnixStream::pair()?;
    core.set_nonblocking(true)?;
    ours.set_nonblocking(true)?;
    let mender = Mender {
        faults: faults.clone(),
        run_id: String::new(),
        offered: Vec::new(),
        devices: BTreeMap::new(),
        epoch: 0,
    };
    let (core, ours) = (UnixStream::from_std(core)?, UnixStream::from_std(ours)?);
    // When one side ends, both sockets are dropped, and the other side sees it.
    tokio::spawn(mender.run(core, ours));
    Ok(plugin)
}

struct Mender {
    faults: Faults,
    run_id: String,
    offered: Vec<String>,
    devices: BTreeMap<u64, String>,
    epoch: u64,
}

fn known<M: Message + Default>(bytes: &Bytes) -> Bytes {
    M::decode(bytes.clone())
        .unwrap_or_default()
        .encode_to_vec()
        .into()
}

impl Mender {
    async fn run(mut self, core: UnixStream, plugin: UnixStream) -> Result<(), ChannelError> {
        let (mut to_core, mut from_core) = channel::<PluginToCore, CoreToPlugin>(core);
        let (mut to_plugin, mut from_plugin) = channel::<CoreToPlugin, PluginToCore>(plugin);
        loop {
            tokio::select! {
                message = from_core.receive() => {
                    let Some(mut message) = message? else { return Ok(()) };
                    if let Some(cancel) = self.forgets(&message) {
                        to_plugin.send(&cancel).await?;
                    }
                    self.down(&mut message);
                    to_plugin.send(&message).await?;
                }
                message = from_plugin.receive() => {
                    let Some(message) = message? else { return Ok(()) };
                    if let Some(ToCore::RegisterUnit(unit)) = &message.message {
                        self.offered = unit.devices.iter().map(|d| d.name.clone()).collect();
                    }
                    to_core.send(&message).await?;
                }
            }
        }
    }

    fn down(&mut self, message: &mut CoreToPlugin) {
        match &mut message.message {
            Some(FromCore::Welcome(welcome)) => self.run_id.clone_from(&welcome.run_id),
            Some(FromCore::UnitRegistered(registered)) => {
                let numbers = registered.device_numbers.iter().copied();
                self.devices = numbers.zip(self.offered.clone()).collect();
                self.epoch = registered.epoch;
            }
            Some(FromCore::Act(act)) => self.mend(act),
            _ => {}
        }
    }

    /// A cancel before its action, after which nothing is left of a cut-off that came before both.
    fn forgets(&self, message: &CoreToPlugin) -> Option<CoreToPlugin> {
        let Some(FromCore::Act(act)) = &message.message else {
            return None;
        };
        if !self.faults.has("forgets-an-early-cut") {
            return None;
        }
        let envelope = act.envelope.clone().unwrap_or_default();
        Some(CoreToPlugin {
            message: Some(FromCore::CancelSending(CancelSending {
                repeat_key: envelope.repeat_key,
                sending: envelope.sending,
                ..CancelSending::default()
            })),
        })
    }

    fn mend(&self, act: &mut Act) {
        let envelope = act.envelope.get_or_insert_default();
        if self.faults.has("takes-any-run") {
            envelope.run_id.clone_from(&self.run_id);
        }
        if self.faults.has("takes-late") {
            envelope.expires_ns = i64::MAX;
        }
        if self.faults.has("takes-any-epoch") {
            // The halts do not pass here, so it is told as an epoch that is not over yet.
            envelope.epoch = envelope.epoch.max(self.epoch) + 1_000_000;
        }
        let Ok(mut content) = ActionContent::decode(act.content.clone()) else {
            return;
        };
        if self.faults.has("takes-any-name")
            && let Some(name) = self.devices.get(&envelope.device_number)
        {
            content.device.clone_from(name);
        }
        if self.faults.has("takes-unknown-fields") {
            content.arguments = match content.r#type.as_str() {
                "start" => known::<Start>(&content.arguments),
                "write" => known::<Write>(&content.arguments),
                "play" => known::<Play>(&content.arguments),
                "call" => known::<Call>(&content.arguments),
                _ => content.arguments,
            };
        }
        act.content = content.encode_to_vec().into();
    }
}
