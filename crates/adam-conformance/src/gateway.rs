//! A proxy in the place of sluice: `CONNECT` to the hosts a box may reach, and plain requests in
//! absolute form, in whose headers it puts a secret in the place of its placeholder. As sluice does,
//! it opens no address of this machine. A name that ends in `.test` stands for one of another machine,
//! and is led here.

use std::io;
use std::net::IpAddr;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UnixListener, UnixStream};

use crate::children::Secret;

/// Before each place that it did not let a box reach, in its standard error.
pub const REFUSED: &str = "gateway: refused ";

/// In the folder of the fake launcher: the certificate of an authority that a box with hosts is to
/// trust, when the fake behind one of them serves TLS.
pub const AUTHORITY: &str = "authority.pem";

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
    if !rules.hosts.contains(&host) || this_machine(&host) {
        eprintln!("{REFUSED}{method} {host}");
        return refuse(&mut inside, "403 Forbidden").await;
    }
    let Ok(mut outside) = TcpStream::connect(led_to(&host)).await else {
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

/// Whether `<host>:<port>` is an address of this machine by its name or as written.
fn this_machine(host: &str) -> bool {
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    let name = name.trim_start_matches('[').trim_end_matches(']');
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost"
        || name.ends_with(".localhost")
        || name.parse::<IpAddr>().is_ok_and(|address| {
            let address = address.to_canonical();
            address.is_loopback() || address.is_unspecified()
        })
}

/// Where the connection for `<host>:<port>` goes.
fn led_to(host: &str) -> String {
    match host.rsplit_once(':') {
        Some((name, port)) if name.ends_with(".test") => format!("127.0.0.1:{port}"),
        _ => host.to_owned(),
    }
}

async fn refuse(socket: &mut UnixStream, status: &str) -> io::Result<()> {
    let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    socket.write_all(answer.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::this_machine;

    #[test]
    fn no_address_of_this_machine_is_opened() {
        for host in [
            "localhost:80",
            "LOCALHOST.:80",
            "model.localhost:80",
            "127.0.0.2:80",
            "[::1]:80",
            "0.0.0.0:80",
            "[::ffff:127.0.0.1]:80",
        ] {
            assert!(this_machine(host), "{host}");
        }
        for host in ["model.test:443", "10.0.0.5:443", "localhost.example:80"] {
            assert!(!this_machine(host), "{host}");
        }
    }
}
