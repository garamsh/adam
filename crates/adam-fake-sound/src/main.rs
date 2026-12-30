//! `adam-fake-sound`: the devices of a body that has no real ones. Started by a launcher it is a
//! connection plugin, whose settings are in the spec. With `attach` it is a host that holds them.

use std::collections::HashMap;
use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::plugin::v1alpha1::StartInfo;
use adam_fake_sound::{SoundError, Sounds, hello, run};
use adam_sdk::attach::attach;
use adam_sdk::session::{Session, SessionError};
use adam_sdk::start::Inherited;
use hyper_util::rt::TokioIo;
use prost_types::value::Kind;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint, Uri};

const USAGE: &str = "\
usage: adam-fake-sound attach --body <folder> --connection <name>
           --first <recording> --second <recording> --second-after-ms <number> --heard <file>
Without `attach` it is started by a launcher, as a plugin.";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let ran = match words.as_slice() {
        // First of all, before anything else opens a file.
        [] => Inherited::take()
            .map_err(|error| format!("not started by a launcher: {error}\n{USAGE}").into())
            .and_then(as_plugin),
        ["attach", options @ ..] => as_host(options),
        _ => Err(USAGE.into()),
    };
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("adam-fake-sound: {error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn as_plugin(inherited: Inherited) -> Result<()> {
    let sounds = Sounds::from_settings(|name| setting(&inherited.info, name))?;
    let (hello, packages) = hello()?;
    let session = Session::open(inherited.main, inherited.halt, hello, packages).await?;
    match run(session, &inherited.info.plugin, sounds).await {
        // The one who started it ends it so.
        Err(SoundError::Session(SessionError::CoreLost)) => Ok(()),
        ran => Ok(ran?),
    }
}

fn setting(info: &StartInfo, name: &str) -> Option<String> {
    match info.settings.as_ref()?.fields.get(name)?.kind.as_ref()? {
        Kind::StringValue(text) => Some(text.clone()),
        Kind::NumberValue(number) => Some(number.to_string()),
        _ => None,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn as_host(words: &[&str]) -> Result<()> {
    let options: HashMap<String, &str> = words
        .chunks(2)
        .map(|pair| match pair {
            [name, value] if name.starts_with("--") => Ok((name[2..].replace('-', "_"), *value)),
            _ => Err(USAGE),
        })
        .collect::<std::result::Result<_, _>>()?;
    let needed = |name: &str| options.get(name).copied().ok_or(USAGE);
    let sounds = Sounds::from_settings(|name| options.get(name).map(|&value| value.to_owned()))?;
    let connection = needed("connection")?;
    let socket = PathBuf::from(needed("body")?).join("body.sock");
    let attached = attach(body(socket.clone()).await?, body(socket).await?, connection)?;
    let (hello, packages) = hello()?;
    let session = Session::open(attached.main, attached.halt, hello, packages).await;
    let ran = match session {
        Ok(session) => run(session, connection, sounds).await,
        Err(error) => Err(error.into()),
    };
    match ran {
        // The status of the attachment says why.
        Err(SoundError::Session(SessionError::CoreLost)) => {
            Err(attached.over.reason().await.into())
        }
        ran => Ok(ran?),
    }
}

/// A connection of its own to the core of this body.
async fn body(socket: PathBuf) -> Result<BodyServiceClient<Channel>> {
    let channel = Endpoint::try_from("http://body")?
        .connect_with_connector(tower::service_fn(move |_: Uri| {
            let socket = socket.clone();
            async move { Ok::<_, std::io::Error>(TokioIo::new(UnixStream::connect(socket).await?)) }
        }))
        .await?;
    Ok(BodyServiceClient::new(channel))
}
