//! The core's own device, `host.text`: what a brain says to whoever is at the host. The core is the
//! receiver of it, and the kept event is the text.

use std::collections::BTreeSet;
use std::sync::Arc;

use adam_contract::body::v1alpha1::{Said, event::Data};
use adam_contract::core::v1alpha1::{End, EndReason, Outcome};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{Act, action_report};
use adam_contract::text::v1alpha1::Say;
use adam_sdk::receive::Receiver;
use prost::Message;

use super::{Core, RunError};
use crate::devices::{HOST, HOST_TEXT};
use crate::host::{Events, Found};
use crate::key::RepeatKey;

impl Core {
    /// Does a `say` whose intent is written: it ends `done` only once the text is kept.
    pub(super) fn serve_say(&mut self, brain: &str, key: &RepeatKey, sending: u32, act: &Act) {
        let end = self.say_end(brain, key, act);
        self.end_say(key, sending, &end);
    }

    fn say_end(&mut self, brain: &str, key: &RepeatKey, act: &Act) -> End {
        let now = self.now();
        let failed = |message: &str| End {
            outcome: Outcome::Failed.into(),
            message: message.to_owned(),
            ended_ns: now,
            ..End::default()
        };
        let envelope = act.envelope.clone().unwrap_or_default();
        let Some(package) = Package::common().ok().and_then(|kinds| {
            let text = |kind: &Package| kind.actions.contains_key("say");
            kinds.into_iter().find(text)
        }) else {
            return failed("the core does not have the kind of its own device");
        };
        let mut receiver = Receiver::new(self.run_id.clone());
        receiver.add(
            envelope.device_number,
            HOST_TEXT,
            Arc::new(package),
            envelope.epoch,
        );
        let action = match receiver.check(act, self.now()) {
            Ok(action) => action,
            Err(refused) => {
                return match refused.report {
                    Some(action_report::Report::Ended(end)) => end,
                    _ => failed("the text was not taken"),
                };
            }
        };
        let Ok(say) = Say::decode(action.arguments) else {
            return failed("the text cannot be read");
        };
        let said = Said {
            brain: brain.to_owned(),
            repeat_key: key.as_str().to_owned(),
            say: Some(say),
        };
        // The kept event is the text, so it is done only once that is on the disk.
        let kept = self.journal.happened(HOST_TEXT, Data::Said(said));
        match kept.and_then(|number| self.journal.sync_events().map(|()| number)) {
            Ok(number) => {
                self.told.send_replace(number);
                End {
                    outcome: Outcome::Done.into(),
                    reason: EndReason::Unspecified.into(),
                    ended_ns: now,
                    ..End::default()
                }
            }
            Err(error) => {
                crate::log::line(format_args!(
                    "a text of `{brain}` is not on the disk: {error}"
                ));
                failed("the text cannot be written down")
            }
        }
    }

    fn end_say(&mut self, key: &RepeatKey, sending: u32, end: &End) {
        match self.journal.ended(HOST, key, sending, end, self.now()) {
            Ok(effects) => self.deliver(effects),
            // It stays open until the next start, which looks whether the text is kept.
            Err(error) => crate::log::line(format_args!(
                "the end of a text is not on the disk: {error}"
            )),
        }
    }

    /// The core has no key of its own device to tell anyone to let go of.
    pub(super) fn forget_own(&mut self) {
        let forgotten = self
            .journal
            .due(HOST)
            .and_then(|due| self.journal.forgotten(HOST, &due.forget));
        if let Err(error) = forgotten {
            crate::log::line(format_args!(
                "the settled keys of `{HOST}` are still on the disk: {error}"
            ));
        }
    }

    /// Settles the texts that a core before this one began: done when the text is kept, and
    /// otherwise never started, so that the brain may send it again.
    pub(super) fn recover_says(&mut self) -> Result<(), RunError> {
        let open = self.journal.open_of(HOST)?;
        if open.is_empty() {
            return Ok(());
        }
        let said = self.said();
        for (key, sending) in open {
            if said.contains(key.as_str()) {
                let end = End {
                    outcome: Outcome::Done.into(),
                    ended_ns: self.now(),
                    ..End::default()
                };
                self.end_say(&key, sending, &end);
            } else {
                let effects = self.journal.not_started(HOST, &key, sending, self.now())?;
                self.deliver(effects);
            }
        }
        Ok(())
    }

    /// The keys of the texts that are kept.
    fn said(&self) -> BTreeSet<String> {
        let events = self.journal.kept_events();
        let mut said = BTreeSet::new();
        let mut after = 0;
        loop {
            match events.after(after, 1000) {
                Ok(Found::Kept(kept)) => {
                    let Some(last) = kept.last() else {
                        return said;
                    };
                    after = last.id;
                    said.extend(kept.into_iter().filter_map(|event| match event.data {
                        Some(Data::Said(text)) => Some(text.repeat_key),
                        _ => None,
                    }));
                }
                Ok(Found::Expired { after: next }) if next > after => after = next,
                _ => return said,
            }
        }
    }
}
