//! A call that is not known is said in the log, so that one who asks for what is not there can be found. A name that
//! comes again is only counted, and so are the names beyond the first few: the log does not grow without end.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use tonic::Code;
use tonic::codegen::{Service, http};
use tower_layer::Layer;

use crate::parts::log;

/// How many names are counted each for itself.
const NAMES: usize = 16;
/// Most characters of a name that are kept.
const NAME: usize = 128;

#[derive(Default)]
struct Calls {
    named: BTreeMap<String, u64>,
    others: u64,
}

impl Calls {
    /// Counts a call of `name`. The line for the log, when there is one: at the first, and each time their number
    /// has doubled.
    fn note(&mut self, name: &str) -> Option<String> {
        let name: String = name.chars().take(NAME).collect();
        let is_counted = self.named.contains_key(&name) || self.named.len() < NAMES;
        let count = match is_counted {
            true => self.named.entry(name.clone()).or_default(),
            false => &mut self.others,
        };
        *count += 1;
        let name = if is_counted { &name } else { "other names" };
        count
            .is_power_of_two()
            .then(|| format!("a call that is not known: {name} ({count} so far)"))
    }
}

/// Puts the count around what serves.
#[derive(Clone, Default)]
pub(super) struct Unknown(Arc<Mutex<Calls>>);

impl<S> Layer<S> for Unknown {
    type Service = Noted<S>;

    fn layer(&self, inner: S) -> Noted<S> {
        let calls = self.clone();
        Noted { inner, calls }
    }
}

#[derive(Clone)]
pub(super) struct Noted<S> {
    inner: S,
    calls: Unknown,
}

impl<S, B, R> Service<http::Request<B>> for Noted<S>
where
    S: Service<http::Request<B>, Response = http::Response<R>>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: http::Request<B>) -> Self::Future {
        let name = request.uri().path().to_owned();
        let calls = self.calls.clone();
        let answer = self.inner.call(request);
        Box::pin(async move {
            let answer = answer.await?;
            // What serves no such call says so at once, beside the answer.
            let status = answer.headers().get("grpc-status");
            if status.is_some_and(|it| Code::from_bytes(it.as_bytes()) == Code::Unimplemented) {
                let mut counted = calls.0.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(line) = counted.note(&name) {
                    log(&line);
                }
            }
            Ok(answer)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Calls, NAMES};

    #[test]
    fn the_same_call_and_many_names_are_counted_and_not_said_each_time() {
        let mut calls = Calls::default();
        let said = (0..100).filter_map(|_| calls.note("/a/b")).count();
        assert_eq!(said, 7);
        let said = (0..1_000).filter_map(|number| calls.note(&format!("/a/{number}")));
        // The names that are counted for themselves, and then the others: 985 of them.
        assert_eq!(said.count(), NAMES - 1 + 10);
        assert_eq!(calls.named.len(), NAMES);
    }
}
