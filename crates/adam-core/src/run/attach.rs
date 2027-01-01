//! Connections that the host holds. The core keeps a session with one as with a plugin, and nobody
//! starts or ends a program for it: the host attaches it, and it is over when its sockets close.

use tokio::sync::watch;

use super::{Core, Session};
use crate::host::{Attached, Failed};

/// Why one is over whose host closed its sockets.
pub(super) const LET_GO: &str = "the host ended its calls";
const REPLACED: &str = "a newer attachment took its place";

impl Core {
    pub(super) fn is_held(&self, name: &str) -> bool {
        self.plugins.get(name).is_some_and(|slot| slot.wanted.held)
    }

    pub(super) fn attach(&mut self, name: &str) -> Result<Attached, Failed> {
        if self.stopping {
            return Err(Failed::Unavailable("the core is stopping".to_owned()));
        }
        // A body that has no spec yet will have one: the host sends the same call again.
        if self.revision == 0 {
            let starting = "the body is starting: it has no spec yet";
            return Err(Failed::Unavailable(starting.to_owned()));
        }
        if !self.is_held(name) {
            let none = format!("the spec has no connection of the host with the name `{name}`");
            return Err(Failed::Precondition(none));
        }
        self.give_up_on(name, REPLACED);
        let now = self.now();
        let Some(slot) = self.plugins.get_mut(name) else {
            return Err(Failed::Unavailable("the connection is gone".to_owned()));
        };
        let instance = slot.watch.attached(now);
        match Session::open(name, &instance, &self.events) {
            Ok((session, [main, halt])) => {
                let (told, ended) = watch::channel(String::new());
                slot.session = Some(session);
                slot.halt_refused = false;
                slot.let_go.clear();
                slot.erased.clear();
                slot.host_told = Some(told);
                Ok(Attached { main, halt, ended })
            }
            Err(error) => {
                crate::log::line(format_args!("no sockets for `{name}`: {error}"));
                slot.watch.ended(&instance, now);
                Err(Failed::Unavailable("no sockets for it".to_owned()))
            }
        }
    }

    /// Ends this session if it is the present one of a connection that the host holds: the host is
    /// told why, and it is over at once.
    pub(super) fn detach(&mut self, name: &str, instance: &str) -> bool {
        let now = self.now();
        let Some(slot) = self.plugins.get_mut(name) else {
            return false;
        };
        if !slot.wanted.held || !slot.watch.ended(instance, now) {
            return false;
        }
        slot.session = None;
        if let Some(told) = slot.host_told.take()
            && !self.stopping
        {
            told.send_replace(slot.reason.clone());
        }
        true
    }
}
