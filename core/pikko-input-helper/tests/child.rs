//! The real helper binary, started the way agentd starts it: a child with
//! its end of a socket pair as fd 3. Only `events` is asked, which touches
//! nothing on screen.
#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Write};
use std::time::{Duration, Instant};

use pikko_agent::computer::{ChildLauncher, Launch};

fn wait_for_exit(child: &mut std::process::Child, within: Duration) -> Option<std::process::ExitStatus> {
    let start = Instant::now();
    while start.elapsed() < within {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn the_helper_answers_on_fd_3_and_exits_when_the_pair_closes() {
    let launcher = ChildLauncher::new(env!("CARGO_BIN_EXE_pikko-input-helper"));
    let (mut ours, child) = launcher.launch().unwrap();
    let mut child = child.expect("a real child");
    ours.set_read_timeout(Some(Duration::from_secs(10))).unwrap();

    ours.write_all(b"{\"id\":41,\"op\":\"events\"}\n").unwrap();
    let mut answer = String::new();
    BufReader::new(ours.try_clone().unwrap()).read_line(&mut answer).unwrap();
    assert_eq!(answer, "{\"id\":41,\"kind\":\"events\",\"value\":[]}\n");

    drop(ours);
    let status = wait_for_exit(&mut child, Duration::from_secs(5));
    if status.is_none() {
        let _ = child.kill();
    }
    assert!(status.is_some_and(|s| s.success()), "exits cleanly once agentd's end closes: {status:?}");
}

#[test]
fn without_its_socket_the_helper_refuses_to_run() {
    for args in [vec![], vec!["--fd", "3"], vec!["--fd", "0"], vec!["--socket", "/tmp/x.sock"]] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_pikko-input-helper"))
            .args(&args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("agentd"), "{args:?}");
    }
}
