//! `adam events` follows the events of a body. Without `--after` it goes on after the last event it
//! showed, which it keeps in the body's folder.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use adam_contract::body::v1beta1::ReadEventsRequest;
use adam_contract::body::v1beta1::read_events_response::Message;
use rustix::fs::FlockOperation;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::sleep;
use tonic::Status;

use crate::arguments::Flag;
use crate::client::{self, Client};
use crate::folder::{self, Folder};
use crate::{App, Failure, render};

const AFTER: Flag = Flag {
    name: "after",
    value: Some("uint"),
    help: "show the events after this one, and leave the kept place alone",
};

const JSON: Flag = Flag {
    name: "json",
    value: None,
    help: "one event of protobuf's JSON form on each line",
};

/// Where the following is.
struct Place {
    after: u64,
    /// Where it is kept, and nothing when `--after` was given.
    kept: Option<Folder>,
    /// It could not be written the last time.
    unkept: bool,
}

impl App {
    pub(crate) async fn events(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let given = self.parse("events", &[AFTER, JSON], arguments)?;
        let [name] = given.rest.as_slice() else {
            return Err(Failure::usage());
        };
        // The parser let through only a number.
        let after = given.value("after").parse().unwrap_or(0);
        let json = given.value("json") == "true";
        let folder = self.folder(name)?;
        // A core that no `adam run` holds is not followed: nothing tells when it is over.
        if !folder.running()? {
            return Err(client::not_running(&folder));
        }
        let mut core = self.core(name)?;
        let mut place = Place {
            after,
            kept: None,
            unkept: false,
        };
        let _held;
        if !given.given("after") {
            let lock = folder::lock(
                &folder.cursor_lock(),
                FlockOperation::NonBlockingLockExclusive,
            )?;
            let Some(lock) = lock else {
                return Err(Failure::new(
                    "another `adam events` follows this body; give --after to read beside it",
                ));
            };
            _held = lock;
            place.after = read_cursor(&folder.cursor())?;
            place.kept = Some(self.folder(name)?);
        }
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        loop {
            let followed = tokio::select! {
                followed = self.follow(&mut core, json, &mut place) => followed,
                _ = interrupt.recv() => return Ok(()),
                _ = terminate.recv() => return Ok(()),
                _ = hangup.recv() => return Ok(()),
            };
            // The stream ends only with the connection, however that is told.
            match followed {
                Err(Followed::Stream(status)) if !client::unanswered(&status) => {
                    return Err(client::plain(&status));
                }
                Err(Followed::Shown(why)) => return Err(why),
                Err(Followed::Stream(_)) | Ok(()) => {}
            }
            // It goes on when the core is back.
            if !folder.running()? {
                return Ok(());
            }
            tokio::select! {
                () = sleep(Duration::from_millis(200)) => {}
                _ = interrupt.recv() => return Ok(()),
                _ = terminate.recv() => return Ok(()),
                _ = hangup.recv() => return Ok(()),
            }
        }
    }

    /// Shows one stream of events. Each is shown before the place behind it is kept, so a follower
    /// that is killed shows at most that one again and loses none.
    async fn follow(
        &mut self,
        core: &mut Client,
        json: bool,
        place: &mut Place,
    ) -> Result<(), Followed> {
        let request = ReadEventsRequest {
            after: place.after,
            types: Vec::new(),
        };
        let mut stream = core.body.read_events(request).await?.into_inner();
        while let Some(response) = stream.message().await? {
            match response.message {
                Some(Message::Event(event)) => {
                    // The core sends none twice; this holds the promise to the person when one does.
                    if event.id <= place.after {
                        continue;
                    }
                    if json {
                        writeln!(self.out, "{}", render::event_json(&event)?)?;
                    } else {
                        writeln!(self.out, "{}", render::event(&event))?;
                    }
                    self.out.flush()?;
                    place.after = event.id;
                }
                Some(Message::Expired(expired)) => {
                    writeln!(
                        self.err,
                        "adam: events after {} are missing; they go on after {}",
                        place.after, expired.after
                    )?;
                    let status = expired.status.unwrap_or_default();
                    write!(self.err, "{}", render::status("the body now", &status))?;
                    place.after = expired.after;
                }
                None => {
                    return Err(Followed::Shown(Failure::new(
                        "the core sent a message of the events that this command line does not know",
                    )));
                }
            }
            self.keep(place)?;
        }
        Ok(())
    }

    fn keep(&mut self, place: &mut Place) -> Result<(), Failure> {
        let Some(folder) = &place.kept else {
            return Ok(());
        };
        // What can be shown is shown, also when the place cannot be written, as on a full disk.
        let written = write_cursor(&folder.cursor(), place.after);
        if let Err(why) = &written
            && !place.unkept
        {
            writeln!(
                self.err,
                "adam: {why}; the events go on, and a later `adam events` may show some again"
            )?;
        }
        place.unkept = written.is_err();
        Ok(())
    }
}

/// Why a stream of events is over.
enum Followed {
    Stream(Status),
    Shown(Failure),
}

impl From<Status> for Followed {
    fn from(status: Status) -> Self {
        Self::Stream(status)
    }
}

impl From<Failure> for Followed {
    fn from(why: Failure) -> Self {
        Self::Shown(why)
    }
}

impl From<std::io::Error> for Followed {
    fn from(why: std::io::Error) -> Self {
        Self::Shown(why.into())
    }
}

fn read_cursor(path: &Path) -> Result<u64, Failure> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(why) if why.kind() == ErrorKind::NotFound => return Ok(0),
        Err(why) => return Err(Failure::new(format!("read the kept place: {why}"))),
    };
    text.trim().parse().map_err(|_| {
        Failure::new(format!(
            "the kept place in {} is not a number; delete the file to read from the oldest event",
            path.display()
        ))
    })
}

/// Replaces the file, so that it holds a whole number at any moment.
fn write_cursor(path: &Path, place: u64) -> Result<(), Failure> {
    let next = path.with_extension("new");
    let written = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&next)
        .and_then(|mut file| std::io::Write::write_all(&mut file, format!("{place}\n").as_bytes()))
        .and_then(|()| fs::rename(&next, path));
    written.map_err(|why| Failure::new(format!("keep the place: {why}")))
}
