//! The part on a real core: the list of a tool server and one call, for a brain that the test plays.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::error::Error;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write, pipe};
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use adam_contract::start::v1alpha1::Start;
use adam_core_decide::{Joined, Kind, Part};
use adam_core_linux::store::StoreError;
use adam_core_linux::way::{Local, Remote, Run, start};
use adam_link::word::Word as W;
use adam_link::{Act, Hello, Key, Outcome, Use, Word};
use adam_sdk::kinds::messages::tools;
use command_fds::{CommandFdExt as _, FdMapping};
use prost::Message as _;
use serde_json::{Value, json};

type Failed = Box<dyn Error>;

/// Long enough that a loaded machine does not make the test fail.
const SOON: Duration = Duration::from_secs(20);

/// A core that knows the kind, and the connection that it started. Ends both when it goes.
struct Body {
    remote: Remote,
    run: Option<JoinHandle<Result<(), StoreError>>>,
    tools: Option<Child>,
}

impl Drop for Body {
    fn drop(&mut self) {
        if let Some(mut tools) = self.tools.take() {
            // It may have ended already.
            let _ = tools.kill();
            let _ = tools.wait();
        }
        self.remote.end();
        if let Some(run) = self.run.take() {
            let _ = run.join();
        }
    }
}

impl Body {
    fn new(folder: &Path) -> Result<Self, Failed> {
        let kind = Kind::parse(tools::KIND.package).map_err(|error| format!("{error:?}"))?;
        let run = Run::open(folder, move |_| Ok(vec![kind.clone()]))?;
        let remote = run.remote();
        let run = thread::spawn(move || run.run(|_| {}));
        Ok(Self {
            remote,
            run: Some(run),
            tools: None,
        })
    }

    /// Starts the connection to the server at `url`.
    fn tools(&mut self, url: &str) -> Result<(), Failed> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_adam-tools"));
        command.stderr(Stdio::piped());
        let (_, child) = start(&self.remote, part("web"), command, &info(url), b"")?;
        self.tools = Some(child);
        Ok(())
    }

    /// Ends the connection and returns what it said on its own.
    fn said(&mut self) -> Result<String, Failed> {
        let mut tools = self.tools.take().ok_or("not started")?;
        tools.kill()?;
        Ok(String::from_utf8(tools.wait_with_output()?.stderr)?)
    }
}

/// The start information of a connection to `url`.
fn info(url: &str) -> Vec<u8> {
    let url = prost_types::Value {
        kind: Some(prost_types::value::Kind::StringValue(url.to_owned())),
    };
    let start = Start {
        name: "web".to_owned(),
        settings: Some(prost_types::Struct {
            fields: [("url".to_owned(), url)].into(),
        }),
        ..Start::default()
    };
    start.encode_to_vec()
}

fn part(name: &str) -> Part {
    Part {
        name: name.into(),
        lost_after_ms: 60_000,
        away_after_ms: 20_000,
        joined: Joined::All,
        shares_memory: false,
        remembers: false,
        reach: adam_link::Reach::Unspecified,
        may_halt: false,
        asks_to_register: false,
        unguarded: Vec::new(),
        trusted: Vec::new(),
    }
}

/// Answers one request of Streamable HTTP, as a server of the version 2025-11-25 does. A call of
/// `break` gets no answer.
fn answer(mut stream: TcpStream) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut head = String::new();
    while reader.read_line(&mut head)? > 2 {}
    let length = head
        .to_ascii_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: ")?.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => Some(json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "1"},
        })),
        "tools/list" => {
            let object = json!({"type": "object"});
            let tools = ["break", "echo"].map(|name| json!({"name": name, "inputSchema": object}));
            Some(json!({"tools": tools}))
        }
        "tools/call" if request["params"]["name"] == "break" => return Ok(()),
        "tools/call" => {
            let text = request["params"]["arguments"].to_string();
            Some(json!({"content": [{"type": "text", "text": text}]}))
        }
        _ => None,
    };
    let (status, said) = match result {
        Some(result) => {
            let said = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
            ("200 OK", said.to_string())
        }
        None if request["method"] == "server/discover" => ("404 Not Found", String::new()),
        None if request["id"].is_null() => ("202 Accepted", String::new()),
        None => ("405 Method Not Allowed", String::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{said}",
        said.len()
    )
}

/// A brain inside the test, and what the core told it of itself and of the device.
struct Brain {
    way: Local,
    origin: u64,
    tools: u32,
    list: Option<tools::ToolList>,
}

impl Brain {
    fn join(remote: &Remote) -> Self {
        let way = remote.local(part("mind"));
        let uses = Use {
            kind: tools::KIND.name.to_owned(),
            holds: true,
            ..Use::default()
        };
        say(
            &way,
            W::Hello(Hello {
                versions: vec![1],
                max_word: 1 << 20,
                lost_after_ms: 60_000,
                uses: vec![uses],
                ..Hello::default()
            }),
        );
        Self {
            way,
            origin: 0,
            tools: 0,
            list: None,
        }
    }

    /// Hears until the core has told of the device and of the server's list.
    fn meet(&mut self) -> Result<(), Failed> {
        let until = Instant::now() + SOON;
        while self.tools == 0 || self.list.is_none() {
            match hear(&self.way, until)? {
                W::Hello(hello) => self.origin = hello.origin,
                W::Register(register) => {
                    for device in register.devices {
                        self.tools = device.number;
                    }
                }
                W::Event(event) => {
                    self.list = Some(tools::ToolList::decode(event.data.as_slice())?);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Calls a tool and hears until the call of this number has ended.
    fn call(&self, number: u64, tool: &str) -> Result<adam_link::Ended, Failed> {
        let call = tools::Call {
            tool: tool.to_owned(),
            arguments: r#"{"a":1}"#.to_owned(),
        };
        let act = Act {
            device: self.tools,
            r#type: tools::action::CALL,
            key: Some(Key {
                origin: self.origin,
                number,
            }),
            arguments: call.encode_to_vec(),
            epoch: u32::MAX,
            ..Act::default()
        };
        say(&self.way, W::Act(act));
        let until = Instant::now() + SOON;
        loop {
            if let W::Report(report) = hear(&self.way, until)?
                && report.key.is_some_and(|key| key.number == number)
            {
                match report.what {
                    Some(adam_link::report::What::Ended(ended)) => return Ok(ended),
                    Some(adam_link::report::What::NotStarted(not)) => {
                        return Err(format!("not started: {not:?}").into());
                    }
                    _ => {}
                }
            }
        }
    }
}

fn say(way: &Local, word: W) {
    way.say(Word { word: Some(word) });
}

fn hear(way: &Local, until: Instant) -> Result<W, Failed> {
    while Instant::now() < until {
        if let Some(word) = way
            .hear(Duration::from_millis(100))
            .and_then(|word| word.word)
        {
            return Ok(word);
        }
    }
    Err("the core said nothing more".into())
}

#[test]
fn lists_and_calls_the_tools_for_a_brain_of_a_core() -> Result<(), Failed> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // A connection that breaks is seen by the part.
            thread::spawn(move || answer(stream));
        }
    });
    let dir = tempfile::tempdir()?;
    let core = dir.path().join("core");
    fs::create_dir(&core)?;
    let mut body = Body::new(&core)?;
    let mut brain = Brain::join(&body.remote);
    body.tools(&format!("http://{address}/mcp?key=secret"))?;
    brain.meet()?;

    let list = brain.list.take().ok_or("no list")?;
    let names: Vec<&str> = list.tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["break", "echo"]);

    let ended = brain.call(1, "echo")?;
    assert_eq!(ended.outcome(), Outcome::Done, "{ended:?}");
    let end = tools::CallEnd::decode(ended.detail.as_slice())?;
    let text = tools::part::What::Text(r#"{"a":1}"#.to_owned());
    assert_eq!(end.parts, [tools::Part { what: Some(text) }]);

    let ended = brain.call(2, "break")?;
    assert_eq!(ended.outcome(), Outcome::Unspecified, "{ended:?}");
    assert!(!format!("{ended:?}").contains("secret"), "{ended:?}");
    let said = body.said()?;
    assert!(!said.contains("secret"), "{said}");
    Ok(())
}

/// A core that stops answers no hello, so a connection that has just started is asked to end before
/// it has its welcome.
#[test]
fn ends_when_it_is_asked_to_before_its_welcome() -> Result<(), Failed> {
    let (main, mut core) = UnixStream::pair()?;
    let (halt, _urgent) = UnixStream::pair()?;
    let file = |bytes: &[u8]| -> io::Result<OwnedFd> {
        let (read, mut write) = pipe()?;
        write.write_all(bytes)?;
        Ok(read.into())
    };
    let info = info("http://tools.invalid/mcp");
    let files: [OwnedFd; 4] = [main.into(), halt.into(), file(&info)?, file(b"")?];
    let mappings = (3..)
        .zip(files)
        .map(|(child_fd, parent_fd)| FdMapping {
            parent_fd,
            child_fd,
        })
        .collect();
    let mut command = Command::new(env!("CARGO_BIN_EXE_adam-tools"));
    command.fd_mappings(mappings)?;
    let mut tools = command.spawn()?;
    core.set_read_timeout(Some(SOON))?;
    let mut length = [0; 4];
    core.read_exact(&mut length)?;

    let asked = Instant::now();
    let pid = tools.id().to_string();
    assert!(Command::new("kill").arg(pid).status()?.success());
    let status = loop {
        if let Some(status) = tools.try_wait()? {
            break status;
        }
        if asked.elapsed() > Duration::from_secs(3) {
            tools.kill()?;
            return Err("it did not end".into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "{status}");
    Ok(())
}
