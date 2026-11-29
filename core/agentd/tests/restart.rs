//! agentd exits cleanly once its program file is replaced and it is idle, so
//! systemd or launchd can start the new version.

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A private copy of agentd, so the test can replace it.
fn copy_of_agentd(dir: &Path) -> PathBuf {
    let exe = dir.join("agentd");
    std::fs::copy(env!("CARGO_BIN_EXE_agentd"), &exe).unwrap();
    exe
}

fn spawn(exe: &Path, socket: &Path) -> Guard {
    Guard(
        Command::new(exe)
            .arg("--socket")
            .arg(socket)
            .arg("--fake-system")
            .env("PIKKO_RESTART_CHECK_MS", "100")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

fn wait_for(socket: &Path) {
    let end = Instant::now() + Duration::from_secs(10);
    while UnixStream::connect(socket).is_err() {
        assert!(Instant::now() < end, "daemon did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What dpkg and brew do: a new file renamed into place.
fn replace(exe: &Path) {
    let new = exe.with_file_name("agentd.new");
    std::fs::copy(exe, &new).unwrap();
    std::fs::rename(&new, exe).unwrap();
}

#[test]
fn a_replaced_program_exits_for_a_restart_when_idle() {
    let dir = tempfile::tempdir().unwrap();
    let exe = copy_of_agentd(dir.path());
    let socket = dir.path().join("run/agentd.sock");
    let mut d = spawn(&exe, &socket);
    wait_for(&socket);
    replace(&exe);

    let end = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(s) = d.0.try_wait().unwrap() {
            break s;
        }
        assert!(Instant::now() < end, "agentd kept running after being replaced");
        std::thread::sleep(Duration::from_millis(50));
    };
    // 75 (EX_TEMPFAIL), not 0: systemd restarts it under Restart=always and
    // under an older unit's Restart=on-failure; launchd KeepAlive either way.
    assert_eq!(status.code(), Some(75), "{status}");
    let mut err = String::new();
    d.0.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert!(err.contains("A new version of agentd was installed"), "{err}");
    assert!(!socket.exists(), "the socket is cleaned up");
}

#[test]
fn an_unchanged_program_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let exe = copy_of_agentd(dir.path());
    let socket = dir.path().join("run/agentd.sock");
    let mut d = spawn(&exe, &socket);
    wait_for(&socket);
    std::thread::sleep(Duration::from_millis(600));
    assert!(d.0.try_wait().unwrap().is_none(), "agentd stopped without a reason");
    assert!(UnixStream::connect(&socket).is_ok());
}

#[test]
fn a_pending_approval_holds_the_restart_back() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    let exe = copy_of_agentd(dir.path());
    let socket = dir.path().join("run/agentd.sock");
    let mut d = spawn(&exe, &socket);
    wait_for(&socket);
    // "free up space" waits for an OK.
    let mut s = UnixStream::connect(&socket).unwrap();
    s.write_all(b"{\"type\":\"ask\",\"text\":\"free up space\"}\n").unwrap();
    let mut reply = String::new();
    BufReader::new(&s).read_line(&mut reply).unwrap();
    assert!(reply.contains("needs_approval"), "{reply}");
    replace(&exe);
    std::thread::sleep(Duration::from_millis(800));
    assert!(d.0.try_wait().unwrap().is_none(), "restarted while an approval was waiting");
}
