//! `adam-arm`: a simulated arm for a body, and a brain that moves it. `attach` is a host that holds the
//! arm. `brain` is started by a launcher, as a plugin. `kind` writes the package of the arm's kind, for
//! the body's spec.

use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use adam_arm::brain::{self, Script};
use adam_arm::host::{self, Held};
use adam_arm::{ArmError, PACKAGE, package};
use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_sdk::attach::attach;
use adam_sdk::session::{Session, SessionError};
use adam_sdk::start::Inherited;
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint, Uri};

const USAGE: &str = "\
usage: adam-arm attach --body <folder> --connection <name> --log <file>
       adam-arm brain
       adam-arm kind";
/// How long it waits before it looks for the core again.
const AGAIN: Duration = Duration::from_millis(200);

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let ran = match words.as_slice() {
        [
            "attach",
            "--body",
            body,
            "--connection",
            connection,
            "--log",
            log,
        ] => as_host(Path::new(body), connection, PathBuf::from(log)),
        // First of all, before anything else opens a file.
        ["brain"] => Inherited::take()
            .map_err(|error| format!("not started by a launcher: {error}").into())
            .and_then(as_brain),
        ["kind"] => std::io::stdout().write_all(PACKAGE).map_err(Into::into),
        _ => Err(USAGE.into()),
    };
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("adam-arm: {error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn as_brain(inherited: Inherited) -> Result<()> {
    let script = Script::from_settings(&inherited.info)?;
    let hello = brain::hello()?;
    let session = Session::open(inherited.main, inherited.halt, hello, [package()?]).await?;
    match brain::run(session, script).await {
        // The one who started it ends it so.
        Err(ArmError::Session(SessionError::CoreLost)) => Ok(()),
        ran => Ok(ran?),
    }
}

/// Holds the arm for ever, and attaches it again whenever the core or the link was gone.
#[tokio::main(flavor = "current_thread")]
async fn as_host(folder: &Path, connection: &str, log: PathBuf) -> Result<()> {
    let held = Held::default();
    let socket = folder.join("body.sock");
    tokio::select! {
        kept = held.keep(log) => Ok(kept?),
        () = stay(&socket, connection, &held) => Ok(()),
    }
}

/// Whatever ends an attachment, the arm needs one who holds it, so this goes on for ever.
async fn stay(socket: &Path, connection: &str, held: &Held) {
    loop {
        if let Err(error) = serve(socket, connection, held).await {
            eprintln!("the arm is on its own: {error}");
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// Serves until the core is lost.
async fn serve(socket: &Path, connection: &str, held: &Held) -> Result<()> {
    // A connection for each, so that a halt waits behind nothing.
    let attached = attach(body(socket).await?, body(socket).await?, connection)?;
    let session = Session::open(attached.main, attached.halt, host::hello()?, [package()?]).await;
    let served = match session {
        Ok(session) => host::serve(session, connection, held).await,
        Err(error) => Err(error.into()),
    };
    match served {
        // The status of the attachment says why.
        Err(ArmError::Session(SessionError::CoreLost)) => {
            Err(attached.over.reason().await.to_string().into())
        }
        served => Ok(served?),
    }
}

async fn body(socket: &Path) -> Result<BodyServiceClient<Channel>> {
    let socket = socket.to_owned();
    let channel = Endpoint::try_from("http://body")?
        .connect_with_connector(tower::service_fn(move |_: Uri| {
            let socket = socket.clone();
            async move { Ok::<_, std::io::Error>(TokioIo::new(UnixStream::connect(socket).await?)) }
        }))
        .await?;
    Ok(BodyServiceClient::new(channel))
}
