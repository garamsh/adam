//! A proxy in the place of sluice: `CONNECT` to the hosts a box may reach, and plain requests in
//! absolute form, in whose headers it puts a secret in the place of its placeholder.

use std::io;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UnixListener, UnixStream};

use crate::children::Secret;

/// Before each place that it did not let a box reach, in its standard error.
pub const REFUSED: &str = "gateway: refused ";

const MAX_HEAD: usize = 64 * 1024;

/// A secret and where it goes.
#[derive(Clone, Debug)]
pub struct Bound {
    /// `<host>:<port>`.
    pub hosts: Vec<String>,
    /// What the box sends.
    pub placeholder: String,
    /// What the host gets.
    pub value: Secret,
}

/// What one box may reach.
#[derive(Clone, Debug)]
pub struct Rules {
    /// `<host>:<port>`.
    pub hosts: Vec<String>,
    /// Its secrets.
    pub secrets: Vec<Bound>,
}

/// Serves the box until the listener fails.
pub async fn serve(listener: UnixListener, rules: Rules) {
    while let Ok((socket, _)) = listener.accept().await {
        let rules = rules.clone();
        tokio::spawn(async move {
            // The program in the box sees its connection end.
            let _ = carry(socket, &rules).await;
        });
    }
}

async fn carry(mut inside: UnixStream, rules: &Rules) -> io::Result<()> {
    let mut head = Vec::new();
    let end = loop {
        if let Some(at) = head.windows(4).position(|four| four == b"\r\n\r\n") {
            break at + 4;
        }
        if head.len() > MAX_HEAD || inside.read_buf(&mut head).await? == 0 {
            return refuse(&mut inside, "400 Bad Request").await;
        }
    };
    let rest = head.split_off(end);
    let Ok(head) = String::from_utf8(head) else {
        return refuse(&mut inside, "400 Bad Request").await;
    };
    let mut words = head.split(' ');
    let (method, target) = (
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    );
    let (host, path) = if method == "CONNECT" {
        (target.to_owned(), "")
    } else if let Some(target) = target.strip_prefix("http://") {
        let (host, path) = target.split_once('/').unwrap_or((target, ""));
        let host = if host.contains(':') {
            host.to_owned()
        } else {
            format!("{host}:80")
        };
        (host, path)
    } else {
        return refuse(&mut inside, "400 Bad Request").await;
    };
    let mut forward = String::new();
    if method != "CONNECT" {
        forward = head.replacen(target, &format!("/{path}"), 1);
        let line = forward.find("\r\n").unwrap_or(0);
        for secret in &rules.secrets {
            if forward.contains(&secret.placeholder) {
                let in_line = forward[..line].contains(&secret.placeholder);
                if in_line || !secret.hosts.contains(&host) {
                    return refuse(&mut inside, "403 Forbidden").await;
                }
                forward = forward.replace(&secret.placeholder, secret.value.expose());
            }
        }
    }
    if !rules.hosts.contains(&host) {
        eprintln!("{REFUSED}{method} {host}");
        return refuse(&mut inside, "403 Forbidden").await;
    }
    let Ok(mut outside) = TcpStream::connect(&host).await else {
        return refuse(&mut inside, "502 Bad Gateway").await;
    };
    if method == "CONNECT" {
        inside.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
    } else {
        outside.write_all(forward.as_bytes()).await?;
    }
    outside.write_all(&rest).await?;
    tokio::io::copy_bidirectional(&mut inside, &mut outside).await?;
    Ok(())
}

async fn refuse(socket: &mut UnixStream, status: &str) -> io::Result<()> {
    let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    socket.write_all(answer.as_bytes()).await
}
