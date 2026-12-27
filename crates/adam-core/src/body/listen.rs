//! The socket of the contract. Only the core's own user reaches it: the file lets no other user
//! connect, and a connection of another user is closed all the same.

use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;

use tokio::net::{UnixListener, UnixStream};
use tokio_stream::wrappers::UnixListenerStream;
use tokio_stream::{Stream, StreamExt};

/// Listens on `path`, also when the socket of a core before is still there. The journal, which one
/// core has at a time, keeps a second core from taking the socket of the first.
pub(super) fn own_user_only(
    path: &Path,
) -> io::Result<impl Stream<Item = io::Result<UnixStream>> + use<>> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => return Err(io::Error::other("body.sock is there and is no socket")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    let own = rustix::process::geteuid().as_raw();
    Ok(
        UnixListenerStream::new(listener).filter(move |accepted| match accepted {
            Ok(stream) => stream.peer_cred().is_ok_and(|peer| peer.uid() == own),
            Err(_) => true,
        }),
    )
}
