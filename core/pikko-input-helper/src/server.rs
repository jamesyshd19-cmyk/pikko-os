//! The helper's private socket: a 0700 folder, a 0600 socket, and only
//! connections from this same user are answered.

use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

use pikko_agent::computer::{InputHelper, serve_connection};
use tokio::net::UnixListener;

/// Makes the socket at `socket`, refusing to take over a live one or to
/// remove anything that isn't a socket.
pub fn bind(socket: &Path) -> std::io::Result<std::os::unix::net::UnixListener> {
    if let Some(dir) = socket.parent().filter(|d| !d.as_os_str().is_empty()) {
        // Only a folder this helper creates is locked down; an existing one
        // (like /tmp) is never touched.
        let created = !dir.exists();
        std::fs::create_dir_all(dir)?;
        if created {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(socket) {
        if !meta.file_type().is_socket() {
            return Err(std::io::Error::other("something else is already at the socket path"));
        }
        if std::os::unix::net::UnixStream::connect(socket).is_ok() {
            return Err(std::io::Error::other("the screen helper is already running"));
        }
        std::fs::remove_file(socket)?;
    }
    let listener = bind_private(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Binds with a umask that leaves no group or other access, so the socket is
/// never even briefly wider than 0600.
fn bind_private(socket: &Path) -> std::io::Result<std::os::unix::net::UnixListener> {
    // SAFETY: umask only changes this process's file creation mask.
    let old = unsafe { libc::umask(0o177) };
    let result = std::os::unix::net::UnixListener::bind(socket);
    // SAFETY: as above; puts the old mask back.
    unsafe { libc::umask(old) };
    result
}

/// Answers connections until the process is told to stop, then removes the socket.
pub async fn run(listener: std::os::unix::net::UnixListener, socket: &Path, helper: Arc<dyn InputHelper>) {
    let listener = match UnixListener::from_std(listener) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("I couldn't start listening: {e}");
            return;
        }
    };
    // SAFETY: geteuid only reads this process's user id.
    let me = unsafe { libc::geteuid() };
    let Ok(mut terminate) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    else {
        return;
    };
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                // The folder and socket modes already keep others out; this
                // is a second lock on the same door.
                if !stream.peer_cred().is_ok_and(|c| c.uid() == me) {
                    continue;
                }
                let helper = helper.clone();
                tokio::spawn(async move { serve_connection(&*helper, stream).await });
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate.recv() => break,
        }
    }
    let _ = std::fs::remove_file(socket);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The umask is process-wide, so tests that bind take turns.
    static UMASK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn short_dir() -> tempfile::TempDir {
        tempfile::Builder::new().prefix("pk").tempdir_in("/tmp").unwrap()
    }

    #[test]
    fn the_socket_is_private_even_with_a_wide_open_umask() {
        let _turn = UMASK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = short_dir();
        let socket = dir.path().join("sub").join("i.sock");
        // SAFETY: test-only umask change, put back below.
        let before = unsafe { libc::umask(0) };
        let listener = bind(&socket).unwrap();
        let after = unsafe { libc::umask(before) };
        assert_eq!(after, 0, "the old umask is put back");
        let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode = std::fs::metadata(socket.parent().unwrap()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        drop(listener);
    }

    #[test]
    fn a_live_helper_is_never_replaced_and_other_files_never_removed() {
        let _turn = UMASK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = short_dir();
        let socket = dir.path().join("i.sock");
        let live = bind(&socket).unwrap();
        assert!(bind(&socket).is_err(), "a running helper keeps its socket");
        drop(live);
        // A stale socket left behind is cleared.
        assert!(bind(&socket).is_ok());

        let file = dir.path().join("not-a-socket");
        std::fs::write(&file, "keep me").unwrap();
        assert!(bind(&file).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep me");
    }
}
