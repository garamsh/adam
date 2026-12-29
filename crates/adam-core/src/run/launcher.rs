//! The connection to the launcher, made again when it ends (`adam.launcher.v1alpha1`).

use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::time::Duration;

use adam_contract::launcher::v1alpha1::{CoreToLauncher, LauncherToCore};
use adam_sdk::descriptors::{self, Reader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use super::Event;

/// A request, and the open files that go with it.
pub(super) type Request = (CoreToLauncher, Vec<OwnedFd>);

const AGAIN_AFTER: Duration = Duration::from_millis(100);

/// Keeps a connection to the socket at `path` for as long as the core runs.
pub(super) async fn connect(path: PathBuf, events: mpsc::Sender<Event>) {
    loop {
        if let Ok(socket) = UnixStream::connect(&path).await {
            let (requests, waiting) = mpsc::unbounded_channel();
            if events.send(Event::LauncherUp(requests)).await.is_err() {
                return;
            }
            tokio::select! {
                () = read(&socket, &events) => {}
                () = write(&socket, waiting) => {}
            }
            if events.send(Event::LauncherDown).await.is_err() {
                return;
            }
        }
        tokio::time::sleep(AGAIN_AFTER).await;
    }
}

async fn read(socket: &UnixStream, events: &mpsc::Sender<Event>) {
    let mut reader = Reader::default();
    loop {
        match reader.receive::<LauncherToCore>(socket).await {
            Ok(Some((message, files))) => {
                if events.send(Event::Launcher(message, files)).await.is_err() {
                    return;
                }
            }
            Ok(None) => return,
            Err(error) => {
                crate::log::line(format_args!(
                    "the connection to the launcher broke: {error}"
                ));
                return;
            }
        }
    }
}

async fn write(socket: &UnixStream, mut waiting: mpsc::UnboundedReceiver<Request>) {
    while let Some((message, files)) = waiting.recv().await {
        let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
        if let Err(error) = descriptors::send(socket, &message, &files).await {
            crate::log::line(format_args!(
                "the connection to the launcher broke: {error}"
            ));
            return;
        }
    }
}
