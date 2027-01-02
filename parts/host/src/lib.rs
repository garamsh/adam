//! The part that gives a brain the host: one device of the kind `text`, by which a brain says a
//! text to whoever is there. What the host says goes to the brain through the core, not through here.
//!
//! The part keeps nothing. The core writes an action down before it sends it, so a text is on a disk
//! when it arrives here, and the host reads it from what the core wrote.

use adam_sdk::connection::{Action, Connection, Event, Program, Reporter, Unsure};
use adam_sdk::device::{Kind, Offer, Reach, Unit};
use adam_sdk::end::{End, Why};
use adam_sdk::link::Link;
use bytes::Bytes;

/// What went wrong.
pub type Failure = Box<dyn std::error::Error + Send + Sync>;

/// The name of the device within the part.
const DEVICE: &str = "text";

/// The part's one entry: its connection. It ends when the core is lost or does not take the unit.
///
/// # Errors
///
/// When the core is lost, broke the contract or refused the unit.
pub async fn run(link: Link) -> Result<(), Failure> {
    let program = Program {
        name: "host".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let text = Kind::parse(adam_kinds::text::KIND.package)?;
    let name = text.name().to_owned();
    let mut connection = Connection::open(link, program, vec![text]).await?;
    let reporter = connection.reporter();
    connection
        .register(Unit {
            // A text reaches a person, and runs nothing on this machine.
            reach: Reach::Elsewhere,
            devices: vec![Offer {
                number: 1,
                name: DEVICE.to_owned(),
                kind: name,
                ..Offer::default()
            }],
            ..Unit::default()
        })
        .await?;
    loop {
        match connection.next().await? {
            Event::Act(action) => say(&reporter, action).await?,
            // Nothing is kept, so nothing is known of it: the core sends it again, and the same
            // key is the same one text.
            Event::Ask { sending, .. } => {
                reporter.not_started(&sending, Why::Unspecified, "").await?;
            }
            Event::Halt { epoch } | Event::Release { epoch, .. } => {
                connection.stopped(epoch, Unsure::default()).await?;
            }
            Event::Forget { unit, keys } => reporter.forgotten(&unit, &keys).await?,
            Event::Erase { unit, origin } => reporter.erased(&unit, &origin).await?,
            Event::Refused { reason, .. } => return Err(reason.into()),
            // An action ends as soon as it arrives, so a stop finds it over.
            _ => {}
        }
    }
}

async fn say(reporter: &Reporter, action: Action) -> Result<(), Failure> {
    reporter
        .ended(&action.sending, End::done(Bytes::new()))
        .await?;
    Ok(())
}
