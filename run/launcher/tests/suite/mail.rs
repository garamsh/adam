//! What the program under test has said, to wait on.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adam_sdk::channel::Receiver;
use prost::Message;
use tokio::sync::Notify;

use crate::suite::Failure;

/// How long a check waits for something that has to come.
pub const SOON: Duration = Duration::from_secs(10);

/// Messages in the order they came.
#[derive(Debug)]
pub struct Mail<M> {
    came: Arc<Mutex<Vec<M>>>,
    news: Arc<Notify>,
}

impl<M> Clone for Mail<M> {
    fn clone(&self) -> Self {
        Self {
            came: Arc::clone(&self.came),
            news: Arc::clone(&self.news),
        }
    }
}

impl<M> Default for Mail<M> {
    fn default() -> Self {
        Self {
            came: Arc::default(),
            news: Arc::default(),
        }
    }
}

impl<M: Clone + Send + 'static> Mail<M> {
    /// Collects what comes on a socket.
    pub fn of(mut receiver: Receiver<M>) -> Self
    where
        M: Message + Default,
    {
        let mail = Self::default();
        let into = mail.clone();
        tokio::spawn(async move {
            while let Ok(Some(message)) = receiver.receive().await {
                into.put(message);
            }
        });
        mail
    }

    /// Adds one.
    pub fn put(&self, message: M) {
        self.came
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message);
        self.news.notify_waiters();
    }

    /// The first message that `pick` takes. It is removed; those before it stay.
    pub async fn wait<T>(
        &self,
        what: &str,
        mut pick: impl FnMut(&M) -> Option<T>,
    ) -> Result<T, Failure> {
        tokio::time::timeout(SOON, self.found(&mut pick))
            .await
            .map_err(|_| Failure(format!("nothing came of: {what}")))
    }

    /// The oldest message, whenever it comes.
    pub async fn next(&self) -> M {
        self.found(&mut |message| Some(message.clone())).await
    }

    async fn found<T>(&self, pick: &mut impl FnMut(&M) -> Option<T>) -> T {
        loop {
            let news = self.news.notified();
            tokio::pin!(news);
            news.as_mut().enable();
            if let Some(found) = self.take(&mut *pick) {
                return found;
            }
            news.await;
        }
    }

    /// The first message that is here and that `pick` takes.
    pub fn take<T>(&self, mut pick: impl FnMut(&M) -> Option<T>) -> Option<T> {
        let mut came = self.came.lock().unwrap_or_else(PoisonError::into_inner);
        let (at, found) = came
            .iter()
            .enumerate()
            .find_map(|(at, message)| Some((at, pick(message)?)))?;
        came.remove(at);
        Some(found)
    }

    /// All that is here and was not taken.
    pub fn all(&self) -> Vec<M> {
        self.came
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}
