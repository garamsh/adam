//! The socket of the contract at the limit of open files. One test, in a process of its own, since
//! the limit is the whole process's.

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use adam_core::body::serve;
use adam_core::host::{self, Events, Failed, Found};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use tempfile::TempDir;

struct NoEvents;

impl Events for NoEvents {
    fn after(&self, _: u64, _: usize) -> Result<Found, Failed> {
        Ok(Found::Kept(Vec::new()))
    }
}

#[tokio::test]
async fn at_the_limit_of_open_files_a_new_connection_takes_the_place_of_an_idle_one() {
    let folder = TempDir::new().unwrap();
    let (host, _core) = host::channel(Arc::new(NoEvents));
    let _serving = serve(folder.path(), host).unwrap();
    let socket = folder.path().join("body.sock");
    let idle = UnixStream::connect(&socket).unwrap();
    // It is accepted while files are left.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let limit = getrlimit(Resource::Nofile);
    let low = Rlimit {
        current: Some(256),
        maximum: limit.maximum,
    };
    setrlimit(Resource::Nofile, low).unwrap();
    let mut taken = Vec::new();
    while let Ok(file) = File::open("/dev/null") {
        taken.push(file);
    }
    // One file is left, for the host's end of the connection.
    taken.pop();
    let _new = UnixStream::connect(&socket).unwrap();

    idle.set_nonblocking(true).unwrap();
    let mut idle = &idle;
    let mut ended = false;
    for _ in 0..500 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        match idle.read(&mut [0; 64]) {
            Ok(0) => ended = true,
            // What the server says first.
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::WouldBlock => continue,
            Err(_) => ended = true,
        }
        break;
    }
    assert!(ended, "the idle connection was not closed");
}
