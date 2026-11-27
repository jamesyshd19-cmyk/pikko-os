use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(socket: &std::path::Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_agentd"))
        .arg("--socket")
        .arg(socket)
        .arg("--fake-system")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn wait_for(socket: &std::path::Path) {
    let end = Instant::now() + Duration::from_secs(10);
    while UnixStream::connect(socket).is_err() {
        assert!(Instant::now() < end, "daemon did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_existing_parent_folder_keeps_its_permissions() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let socket = dir.path().join("agentd.sock");
    let _d = Guard(spawn(&socket));
    wait_for(&socket);
    let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755);
    let sock_mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(sock_mode, 0o600);
}

#[test]
fn a_folder_the_daemon_creates_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("run").join("agentd.sock");
    let _d = Guard(spawn(&socket));
    wait_for(&socket);
    let mode = std::fs::metadata(dir.path().join("run")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

#[test]
fn a_second_daemon_does_not_steal_a_live_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("run").join("agentd.sock");
    let _first = Guard(spawn(&socket));
    wait_for(&socket);

    let second = spawn(&socket);
    let out = second.wait_with_output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("already running"), "{err}");
    // The first daemon still answers.
    assert!(UnixStream::connect(&socket).is_ok());
}

#[test]
fn a_stale_socket_file_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("run").join("agentd.sock");
    {
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let _l = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    } // dropped: the file stays but nobody listens
    assert!(socket.exists());
    let _d = Guard(spawn(&socket));
    wait_for(&socket);
}
