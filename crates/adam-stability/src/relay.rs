//! A link that a test can cut: a relay on the loopback in front of another address. While it is
//! cut, what either side sends is held and neither is told, as on a network that is away.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// One relay.
#[derive(Debug)]
pub struct Relay {
    address: SocketAddr,
    cut: Arc<AtomicBool>,
}

impl Relay {
    /// Listens and passes each connection on to `to`.
    pub fn start(to: String) -> io::Result<Relay> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let cut = Arc::new(AtomicBool::new(false));
        let of_listener = Arc::clone(&cut);
        thread::spawn(move || {
            for near in listener.incoming().flatten() {
                while of_listener.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(50));
                }
                let Ok(far) = TcpStream::connect(&to) else {
                    continue;
                };
                for (from, to) in [(near.try_clone(), far.try_clone()), (Ok(far), Ok(near))] {
                    let (Ok(from), Ok(to)) = (from, to) else {
                        continue;
                    };
                    let cut = Arc::clone(&of_listener);
                    thread::spawn(move || pass(from, to, &cut));
                }
            }
        });
        Ok(Relay { address, cut })
    }

    /// The address to connect to in place of the one behind.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Cuts the link, or joins it again.
    pub fn cut(&self, cut: bool) {
        self.cut.store(cut, Ordering::Relaxed);
    }
}

fn pass(mut from: TcpStream, mut to: TcpStream, cut: &AtomicBool) {
    let mut buffer = [0; 64 * 1024];
    while let Ok(read @ 1..) = from.read(&mut buffer) {
        while cut.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
        }
        if to.write_all(&buffer[..read]).is_err() {
            break;
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Write);
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};

    use super::*;

    #[test]
    fn what_is_sent_over_a_cut_link_arrives_after_it_is_joined() -> io::Result<()> {
        let behind = TcpListener::bind("127.0.0.1:0")?;
        let relay = Relay::start(behind.local_addr()?.to_string())?;
        let mut near = TcpStream::connect(relay.address())?;
        let (far, _) = behind.accept()?;
        far.set_read_timeout(Some(Duration::from_millis(300)))?;
        let mut far = BufReader::new(far);
        let mut line = String::new();

        relay.cut(true);
        near.write_all(b"late\n")?;
        assert!(far.read_line(&mut line).is_err());

        relay.cut(false);
        far.read_line(&mut line)?;
        assert_eq!(line, "late\n");
        Ok(())
    }
}
