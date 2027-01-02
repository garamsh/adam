//! What holds the boxes' names, and the folder that is made for the agent.

use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt as _;

use adam_box::stop;

use crate::Layout;
use crate::disk::{DiskError, failed, hex, random, write_whole};

/// The random mark on the disk that holds the boxes' names; it is made once.
pub fn own_mark(at: &Layout) -> Result<[u8; 16], DiskError> {
    let path = at.mark();
    match std::fs::read(&path) {
        Ok(held) => held.try_into().map_err(|_| {
            failed("read", &path)(std::io::Error::new(
                ErrorKind::InvalidData,
                "it does not hold 16 bytes",
            ))
        }),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let mark = random().map_err(failed("draw the mark of", &path))?;
            stop::at("machine-mark.before");
            write_whole(&path, &mark)?;
            stop::at("machine-mark.after");
            Ok(mark)
        }
        Err(error) => Err(failed("read", &path)(error)),
    }
}

/// Makes the folder that is made for the agent where it is not there, and returns its identity. It
/// has a new one each time it is made.
pub fn agent_folder(at: &Layout) -> Result<String, DiskError> {
    let (folder, id_file) = (at.made(), at.made_id());
    if !(folder.exists() && id_file.exists()) {
        let id = random().map_err(failed("draw the identity of", &folder))?;
        // The identity is there before the folder is, so a crash between the two leaves no folder
        // under an old one.
        stop::at("folder-identity.before");
        write_whole(&id_file, hex(&id).as_bytes())?;
        stop::at("folder-identity.after");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .map_err(failed("make", &folder))?;
        stop::at("folder.after");
    }
    std::fs::read_to_string(&id_file).map_err(failed("read", &id_file))
}
