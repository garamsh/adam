//! One body under test: its folders, `adam run` and a caller of the Body contract.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use adam_contract::body::v1alpha1 as contract;
use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::body::v1alpha1::event::Data;
use adam_contract::body::v1alpha1::read_events_response::Message;
use adam_contract::text::v1alpha1::Heard;
use tonic::transport::Channel;

use crate::Error;
use crate::check::Run;
use crate::fake::FakeModel;
use crate::needs::Programs;
use crate::script::{EDITED_FILE, NUMBERS_FILE, Task};

/// The name of the body every test runs.
const NAME: &str = "stability";

/// A body that runs, and the folder all of it is in. Dropping it ends it.
pub struct Body {
    programs: Programs,
    home: PathBuf,
    /// What `XDG_STATE_HOME` names.
    state: PathBuf,
    command_line: Child,
}

/// What a body's events told, up to the last one.
#[derive(Debug, Default, Clone)]
pub struct Events {
    /// The events, in order.
    pub all: Vec<contract::Event>,
}

impl Events {
    /// The texts the body said.
    pub fn said(&self) -> Vec<String> {
        self.data()
            .filter_map(|data| match data {
                Data::Said(said) => said.say.as_ref().map(|say| say.text.clone()),
                _ => None,
            })
            .collect()
    }

    /// The repeat key and sending number of each action sent.
    pub fn sent(&self) -> Vec<(String, u32)> {
        self.data()
            .filter_map(|data| match data {
                Data::ActionSent(sent) => Some((sent.repeat_key.clone(), sent.sending)),
                _ => None,
            })
            .collect()
    }

    /// The data of each event.
    pub fn data(&self) -> impl Iterator<Item = &Data> {
        self.all.iter().filter_map(|event| event.data.as_ref())
    }
}

/// A path as a scalar of YAML.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

fn spec(programs: &Programs, model: &FakeModel) -> String {
    let address = model.address();
    let (brain, sandbox) = (quoted(&programs.brain), quoted(&programs.sandbox));
    format!(
        "name: {NAME}\n\
         plugins:\n\
         - name: llm\n  \
           program: {{path: {brain}}}\n  \
           box: {{hosts: ['{address}']}}\n  \
           brain:\n    \
             key: model\n    \
             settings:\n      \
               instructions: Do the task.\n      \
               models: [{{provider: fake, name: fake, window_tokens: 200000, max_answer_tokens: 8000}}]\n\
         - name: desk\n  \
           program: {{path: {sandbox}}}\n  \
           connection:\n    \
             command_box:\n      \
               folders: [{{source: work, target: /work, writable: true}}]\n\
         routes: [{{connection: desk, brain: llm}}]\n"
    )
}

impl Body {
    /// Writes the files of a run into a new folder and starts the body in it. `wrap` is what the
    /// command line is run under, such as a mount of a small disk.
    pub fn start(programs: &Programs, model: &FakeModel, wrap: &[String]) -> Result<Body, Error> {
        Body::launch(programs, model, wrap, None)
    }

    fn launch(
        programs: &Programs,
        model: &FakeModel,
        wrap: &[String],
        state: Option<&Path>,
    ) -> Result<Body, Error> {
        // Short, since the path of a Unix socket has at most 103 bytes.
        let home = std::env::temp_dir().join(format!(
            "adam-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH.elapsed()?.as_micros() & 0xff_ffff
        ));
        fs::create_dir_all(home.join("work"))?;
        let state = state.map_or_else(|| home.join("state"), Path::to_path_buf);
        fs::create_dir_all(&state)?;
        fs::write(
            home.join("work").join(EDITED_FILE),
            Task::edited_file_before(),
        )?;
        fs::write(home.join("spec.yaml"), spec(programs, model))?;
        fs::write(home.join("key"), "fake-key")?;
        let command_line = run(programs, &home, &state, wrap)?;
        Ok(Body {
            programs: programs.clone(),
            home,
            state,
            command_line,
        })
    }

    /// The same with the state of the body below `state`, which `wrap` mounts a disk of its own
    /// on.
    pub fn start_on(
        programs: &Programs,
        model: &FakeModel,
        wrap: &[String],
        state: &Path,
    ) -> Result<Body, Error> {
        Body::launch(programs, model, wrap, Some(state))
    }

    /// The path under which this process sees what the body sees at `path`.
    pub fn seen(&self, path: &Path) -> Result<PathBuf, Error> {
        let root = PathBuf::from(format!("/proc/{}/root", self.command_line()));
        Ok(root.join(path.strip_prefix("/")?))
    }

    /// The body's folder.
    pub fn folder(&self) -> PathBuf {
        self.state.join("adam").join(NAME)
    }

    /// The folder the commands run in.
    pub fn work(&self) -> PathBuf {
        self.home.join("work")
    }

    /// The programs the body runs.
    pub fn programs(&self) -> &Programs {
        &self.programs
    }

    /// The process of `adam run`.
    pub fn command_line(&self) -> u32 {
        self.command_line.id()
    }

    /// Stops the body with `adam stop` and starts it again from the same spec.
    pub fn restart(&mut self) -> Result<(), Error> {
        let status = Command::new(&self.programs.adam)
            .args(["stop", NAME])
            .env("XDG_STATE_HOME", &self.state)
            .status()?;
        if !status.success() {
            return Err(format!("adam stop: {status}").into());
        }
        self.command_line.wait()?;
        self.run_again()
    }

    /// Starts `adam run` again after it was killed or stopped.
    pub fn run_again(&mut self) -> Result<(), Error> {
        self.command_line = run(&self.programs, &self.home, &self.state, &[])?;
        Ok(())
    }

    /// A caller of the Body contract, once the core answers.
    pub async fn client(&self) -> Result<BodyServiceClient<Channel>, Error> {
        let address = format!("unix://{}", self.folder().join("body.sock").display());
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            match BodyServiceClient::connect(address.clone()).await {
                Ok(client) => return Ok(client),
                Err(error) if Instant::now() > end => return Err(error.into()),
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    }

    /// Gives the body the input of `task`. The same task again is the same input.
    pub async fn say(&self, task: &Task) -> Result<(), Error> {
        let request = contract::SayRequest {
            key: format!("task-{}", task.number),
            source: "person".to_owned(),
            heard: Some(Heard {
                text: format!("task {}", task.number),
                ..Heard::default()
            }),
            ..contract::SayRequest::default()
        };
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            match self.client().await?.say(request.clone()).await {
                Ok(_) => return Ok(()),
                Err(status) if Instant::now() > end => return Err(status.into()),
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    /// The status.
    pub async fn status(&self) -> Result<contract::Status, Error> {
        let request = contract::GetStatusRequest {};
        let response = self.client().await?.get_status(request).await?;
        Ok(response.into_inner().status.ok_or("an empty status")?)
    }

    /// Every event up to the last one the status names.
    pub async fn events(&self) -> Result<Events, Error> {
        let last = self.status().await?.last_event;
        let mut events = Events::default();
        if last == 0 {
            return Ok(events);
        }
        let request = contract::ReadEventsRequest::default();
        let mut stream = self
            .client()
            .await?
            .read_events(request)
            .await?
            .into_inner();
        while let Some(response) = stream.message().await? {
            match response.message {
                Some(Message::Event(event)) => {
                    let id = event.id;
                    events.all.push(event);
                    if id >= last {
                        break;
                    }
                }
                _ => return Err("events are kept no more".into()),
            }
        }
        Ok(events)
    }

    /// Waits until the body has no task and no open action, for as long as `limit`.
    pub async fn idle(&self, limit: Duration) -> Result<(), Error> {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if let Ok(status) = self.status().await
                && status.idle
                && status.open_actions.is_empty()
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Err(format!("the body was not idle within {limit:?}").into())
    }

    /// What the run left behind, for its judgement.
    pub async fn left_behind(&self) -> Result<Run, Error> {
        let events = self.events().await?;
        let read = |name| fs::read_to_string(self.work().join(name));
        Ok(Run {
            numbers: read(NUMBERS_FILE)?,
            edited: read(EDITED_FILE)?,
            said: events.said(),
            sent: events.sent(),
        })
    }
}

fn run(programs: &Programs, home: &Path, state: &Path, wrap: &[String]) -> Result<Child, Error> {
    let mut command = match wrap.split_first() {
        Some((first, rest)) => {
            let mut command = Command::new(first);
            command.args(rest).arg(&programs.adam);
            command
        }
        None => Command::new(&programs.adam),
    };
    let mut key = std::ffi::OsString::from("model=");
    key.push(home.join("key"));
    Ok(command
        .arg("run")
        .arg(home.join("spec.yaml"))
        .arg("--key")
        .arg(key)
        .arg("--core")
        .arg(&programs.core)
        .arg("--launcher")
        .arg(&programs.launcher)
        .env("XDG_STATE_HOME", state)
        .stdin(Stdio::null())
        .spawn()?)
}

impl Drop for Body {
    fn drop(&mut self) {
        // What the programs leave is ended by the death of their parent; the folder goes with them.
        let _ = self.command_line.kill();
        let _ = self.command_line.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}
