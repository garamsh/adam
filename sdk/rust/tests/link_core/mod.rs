//! A core that speaks the Link contract, played by hand over its two sockets.

use std::error::Error;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::time::Duration;

use adam_link::Word;
use adam_link::word::Word as W;
use adam_sdk::link::Link;
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;

pub type Failed = Box<dyn Error>;

/// The core's end of one socket.
pub struct Socket(UnixStream);

impl Socket {
    pub async fn say(&mut self, word: W) -> Result<(), Failed> {
        let word = Word { word: Some(word) }.encode_to_vec();
        self.0.write_u32(u32::try_from(word.len())?).await?;
        Ok(self.0.write_all(&word).await?)
    }

    /// The next word that is not a sign of life.
    pub async fn hear(&mut self) -> Result<W, Failed> {
        loop {
            let length = timeout(Duration::from_secs(10), self.0.read_u32()).await??;
            let mut bytes = vec![0; usize::try_from(length)?];
            self.0.read_exact(&mut bytes).await?;
            match Word::decode(bytes.as_slice())?.word {
                Some(W::Alive(_)) => {}
                word => return Ok(word.ok_or("an empty word")?),
            }
        }
    }
}

pub struct Core {
    pub sure: Socket,
    pub urgent: Socket,
}

pub fn link() -> Result<(Link, Core), Failed> {
    let pair = || -> Result<_, Failed> {
        let (part, core) = StdUnixStream::pair()?;
        core.set_nonblocking(true)?;
        Ok((part, Socket(UnixStream::from_std(core)?)))
    };
    let (main, sure) = pair()?;
    let (halt, urgent) = pair()?;
    Ok((Link::words(main, halt)?, Core { sure, urgent }))
}
