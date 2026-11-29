//! Serving agentd over the socket pair it started this helper with. There
//! is no socket file: only agentd, which holds the other end, can ask.

use std::os::fd::{FromRawFd, OwnedFd};

use pikko_agent::computer::{InputHelper, serve_connection};

/// Takes over `fd` if it is a socket. Called once, at start-up, with the
/// fd number agentd passed.
pub fn take_socket(fd: i32) -> Option<std::os::unix::net::UnixStream> {
    if fd < 3 {
        return None;
    }
    // SAFETY: fstat only fills `st` for an open fd; an unopened fd fails.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 || (st.st_mode & libc::S_IFMT) != libc::S_IFSOCK {
        return None;
    }
    // SAFETY: the fd is open, is a socket, and nothing else in this process owns it.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    Some(std::os::unix::net::UnixStream::from(owned))
}

/// Answers agentd until it closes its end (or exits), then returns.
pub async fn run(stream: std::os::unix::net::UnixStream, helper: &dyn InputHelper) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let Ok(stream) = tokio::net::UnixStream::from_std(stream) else { return };
    serve_connection(helper, stream).await;
}
