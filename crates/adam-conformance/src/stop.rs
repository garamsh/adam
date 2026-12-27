//! When a fake that runs a part of a body has to end: on `SIGTERM`, and when its parent is gone.

use std::fs::File;
use std::future::Future;
use std::io;
use std::os::fd::RawFd;

use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

use crate::children::claim;

/// The reading end of a pipe whose writing end only the parent holds.
#[derive(Debug)]
pub struct Parent(File);

impl Parent {
    /// Takes the number of `--parent-fd`. To be called before anything else is opened, and once.
    pub fn inherited(number: RawFd) -> io::Result<Self> {
        Ok(Self(claim(number)?.into()))
    }
}

/// Is over when this process is asked to end. Without a parent only `SIGTERM` asks.
pub fn asked(parent: Option<Parent>) -> io::Result<impl Future<Output = ()>> {
    let mut term = signal(SignalKind::terminate())?;
    let parent_gone = parent.map(|Parent(mut pipe)| {
        let (gone, parent_gone) = oneshot::channel();
        std::thread::spawn(move || {
            // An error too means that nobody holds the other end for this process.
            let _ = io::copy(&mut pipe, &mut io::sink());
            let _ = gone.send(());
        });
        parent_gone
    });
    Ok(async move {
        let parent_gone = async {
            match parent_gone {
                Some(gone) => drop(gone.await),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = term.recv() => {}
            () = parent_gone => {}
        }
    })
}
