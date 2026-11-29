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
    // N5: apps opened later (open -a) must not inherit agentd's line.
    // SAFETY: fcntl on an fd just checked to be open.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd, IntoRawFd};

    fn cloexec(fd: i32) -> bool {
        // SAFETY: F_GETFD only reads the fd's flags.
        unsafe { libc::fcntl(fd, libc::F_GETFD) & libc::FD_CLOEXEC != 0 }
    }

    #[test]
    fn the_inherited_socket_is_not_passed_on_to_apps_it_opens() {
        let (_ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let fd = theirs.into_raw_fd();
        // As inherited across exec: not close-on-exec.
        // SAFETY: clears the flag on an fd this test owns.
        unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
        assert!(!cloexec(fd));
        let stream = take_socket(fd).expect("a socket");
        assert!(cloexec(stream.as_raw_fd()), "open -a children must not inherit agentd's line");
    }

    #[test]
    fn only_a_socket_above_the_standard_fds_is_taken() {
        let file = std::fs::File::open("/dev/null").unwrap();
        assert!(take_socket(file.as_raw_fd()).is_none(), "not a socket");
        assert!(take_socket(0).is_none() && take_socket(2).is_none());
        assert!(take_socket(1_000_000).is_none(), "not open");
    }
}
