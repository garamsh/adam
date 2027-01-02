use std::error::Error;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use adam_sdk::given::{Part as Given, Value as Setting};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::*;
use crate::service::{Known, follow};
use crate::source::Source;

type Done = Result<(), Box<dyn Error>>;

/// What the fake server answers to a call, by the name of the tool.
#[derive(Clone, Default)]
struct Answers {
    list: Arc<Mutex<Value>>,
    read: Arc<Mutex<Value>>,
    /// The arguments of the last call.
    asked: Arc<Mutex<Value>>,
    /// The server takes a request and says nothing.
    gone: Arc<AtomicBool>,
}

fn locked(value: &Mutex<Value>) -> std::sync::MutexGuard<'_, Value> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answers one request of Streamable HTTP, as a server of the version 2025-11-25 does.
fn answer(mut stream: TcpStream, answers: &Answers) -> io::Result<()> {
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
    if answers.gone.load(Ordering::SeqCst) {
        return Ok(());
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => Some(json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "1"},
        })),
        "tools/call" => {
            locked(&answers.asked).clone_from(&request["params"]["arguments"]);
            let which = match request["params"]["name"].as_str() {
                Some("list_skills") => &answers.list,
                _ => &answers.read,
            };
            Some(locked(which).clone())
        }
        _ => None,
    };
    let (status, body) = match result {
        Some(result) => {
            let body = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
            ("200 OK", body.to_string())
        }
        None if request["id"].is_null() => ("202 Accepted", String::new()),
        None => ("405 Method Not Allowed", String::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

fn serving(answers: Answers) -> io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let answers = answers.clone();
            thread::spawn(move || {
                let _ = answer(stream, &answers);
            });
        }
    });
    Ok(url)
}

fn remote(url: &str) -> Result<Remote, Box<dyn Error>> {
    let given = Given {
        settings: [("url".to_owned(), Setting::Text(url.to_owned()))].into(),
        ..Given::default()
    };
    Ok(Remote::new(&adam_tools::Settings::read(&given)?)?)
}

/// An answer of a tool with one text.
fn text(value: &Value, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": value.to_string()}], "isError": is_error})
}

#[tokio::test]
async fn the_list_of_the_server_is_the_list_with_what_it_could_not_read() -> Done {
    let answers = Answers::default();
    let listed = json!({
        "skills": [
            {"id": "b", "name": "Deploy", "summary": "When you deploy.", "from": "owner"},
            {"id": "a", "name": "Deploy", "summary": ""},
            {"id": "b", "name": "Again", "summary": ""},
            {"id": "", "name": "None", "summary": ""},
        ],
        "unread": "1 skill cannot be read now",
    });
    *locked(&answers.list) = text(&listed, false);
    let remote = remote(&serving(answers)?)?;

    let list = remote
        .list()
        .await
        .map_err(|unlisted| format!("{unlisted:?}"))?;

    let skills: Vec<_> = list
        .skills
        .iter()
        .map(|skill| (skill.id.as_str(), skill.name.as_str(), skill.from.as_str()))
        .collect();
    assert_eq!(skills, [("b", "Deploy", "owner"), ("a", "Deploy", "")]);
    assert_eq!(
        list.unread,
        "1 skill cannot be read now; 2 have no id of their own"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_refuses_the_list_is_said_to_have_listed_nothing() -> Done {
    let answers = Answers::default();
    *locked(&answers.list) = text(&json!("no skills here"), true);
    let remote = remote(&serving(answers)?)?;

    let unlisted = remote.list().await;

    assert!(
        matches!(&unlisted, Err(Unlisted::Unread(why)) if why.contains("no skills here")),
        "{unlisted:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_skill_is_read_by_its_id() -> Done {
    let answers = Answers::default();
    *locked(&answers.read) = text(&json!({"name": "Deploy", "body": "Do it so."}), false);
    let remote = remote(&serving(answers.clone())?)?;

    let read = remote.read("a/b".to_owned()).await;

    let read = read.map_err(|failed| failed.message)?;
    assert_eq!(
        (read.name.as_str(), read.text.as_str()),
        ("Deploy", "Do it so.")
    );
    assert_eq!(*locked(&answers.asked), json!({"skill": "a/b"}));
    Ok(())
}

#[tokio::test]
async fn what_the_server_says_of_a_read_it_refuses_is_passed_on() -> Done {
    let answers = Answers::default();
    *locked(&answers.read) = text(&json!("you are given no such skill"), true);
    let remote = remote(&serving(answers)?)?;

    let failed = remote
        .read("x".to_owned())
        .await
        .err()
        .ok_or("it was read")?;

    assert_eq!(failed.reason, ReadFailureReason::Unspecified);
    assert!(
        failed.message.contains("no such skill"),
        "{}",
        failed.message
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_says_nothing_is_not_reached() -> Done {
    let answers = Answers::default();
    answers.gone.store(true, Ordering::SeqCst);
    let remote = remote(&serving(answers)?)?;

    let unlisted = remote.list().await;
    let failed = remote
        .read("x".to_owned())
        .await
        .err()
        .ok_or("it was read")?;

    assert!(matches!(unlisted, Err(Unlisted::Unreached)), "{unlisted:?}");
    assert_eq!(failed.reason, ReadFailureReason::Unread);
    Ok(())
}

#[tokio::test]
async fn the_device_is_away_once_a_read_missed_the_server_and_the_list_stays() -> Done {
    let answers = Answers::default();
    let listed = json!({"skills": [{"id": "a", "name": "Deploy", "summary": ""}]});
    *locked(&answers.list) = text(&listed, false);
    let remote = Arc::new(remote(&serving(answers.clone())?)?);
    let (told, mut known) = watch::channel(Known::default());
    let following = tokio::spawn(follow(Source::Server(remote.clone()), told));
    let within = Duration::from_secs(20);
    timeout(within, known.wait_for(|known| known.list.is_some())).await??;

    answers.gone.store(true, Ordering::SeqCst);
    assert!(remote.read("a".to_owned()).await.is_err());
    let away = timeout(within, known.wait_for(|known| known.away)).await??;
    assert_eq!(away.list.as_ref().map(|list| list.skills.len()), Some(1));
    drop(away);

    answers.gone.store(false, Ordering::SeqCst);
    timeout(within, known.wait_for(|known| !known.away)).await??;
    following.abort();
    Ok(())
}
