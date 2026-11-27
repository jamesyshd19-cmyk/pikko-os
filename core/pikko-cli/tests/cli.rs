//! Starts the real daemon in its fake-system mode and drives it with `pikko`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Daemon {
    child: Child,
    socket: PathBuf,
    _dir: tempfile::TempDir,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn agentd_binary() -> PathBuf {
    // The daemon lives in another package, so make sure it is built.
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "-p", "agentd", "--quiet"])
        .status()
        .expect("run cargo");
    assert!(status.success(), "could not build agentd");
    // .../target/debug/deps/cli-xxxx -> .../target/debug/agentd
    let exe = std::env::current_exe().unwrap();
    exe.parent().unwrap().parent().unwrap().join("agentd")
}

fn start() -> Daemon {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("run").join("agentd.sock");
    let child = Command::new(agentd_binary())
        .arg("--socket")
        .arg(&socket)
        .arg("--fake-system")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start agentd");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() {
        assert!(Instant::now() < deadline, "agentd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    Daemon { child, socket, _dir: dir }
}

fn pikko(socket: &Path, args: &[&str]) -> (i32, String) {
    let out = assert_cmd::Command::new(env!("CARGO_BIN_EXE_pikko"))
        .arg("--socket")
        .arg(socket)
        .args(args)
        .output()
        .unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).to_string())
}

fn approval_id(output: &str) -> String {
    output
        .lines()
        .find_map(|l| l.trim().strip_prefix("Approval id:"))
        .expect("an approval id line")
        .trim()
        .to_string()
}

#[test]
fn simple_command_runs_without_a_model() {
    let d = start();
    let (code, out) = pikko(&d.socket, &["ask", "brightness up"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Set brightness to"), "{out}");
}

#[test]
fn cleanup_asks_then_undo_puts_back() {
    let d = start();
    let (code, out) = pikko(&d.socket, &["ask", "free up space"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Moves"), "{out}");
    let id = approval_id(&out);

    let (code, out) = pikko(&d.socket, &["approve", &id]);
    assert_eq!(code, 0, "{out}");

    // Approving the same request again must not run it again.
    let (code, _) = pikko(&d.socket, &["approve", &id]);
    assert_ne!(code, 0);

    let (code, out) = pikko(&d.socket, &["undo"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Put back"), "{out}");

    let (_, out) = pikko(&d.socket, &["history"]);
    assert!(out.contains("Moves"), "{out}");
}

#[test]
fn tiers_can_be_listed_and_changed_but_not_user_only() {
    let d = start();
    let (code, out) = pikko(&d.socket, &["tiers"]);
    assert_eq!(code, 0);
    assert!(out.contains("storage.delete"));
    let (code, _) = pikko(&d.socket, &["tiers", "set", "display.brightness", "asks_first"]);
    assert_eq!(code, 0);
    // Brightness now needs approval.
    let (_, out) = pikko(&d.socket, &["ask", "brightness up"]);
    assert!(out.contains("Approval id:"), "{out}");
    let (code, _) = pikko(&d.socket, &["tiers", "set", "auth.password", "just_does_it"]);
    assert_ne!(code, 0);
}

#[test]
fn missing_daemon_gives_a_plain_message() {
    let dir = tempfile::tempdir().unwrap();
    let (code, _) = pikko(&dir.path().join("nope.sock"), &["ask", "mute"]);
    assert_eq!(code, 1);
}

#[test]
fn emptying_the_recoverable_area_asks_and_says_it_cannot_be_undone() {
    let d = start();
    // Nothing has been moved aside yet.
    let (code, out) = pikko(&d.socket, &["empty-staging"]);
    assert_eq!(code, 2, "{out}");
    let (_, out) = pikko(&d.socket, &["ask", "free up space"]);
    let id = approval_id(&out);
    assert_eq!(pikko(&d.socket, &["approve", &id]).0, 0);

    let (code, out) = pikko(&d.socket, &["empty-staging"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("can't be undone"), "{out}");
    let id = approval_id(&out);
    let (code, _) = pikko(&d.socket, &["approve", &id]);
    assert_eq!(code, 0);
    // The cleanup can no longer be put back.
    let (code, _) = pikko(&d.socket, &["undo"]);
    assert_ne!(code, 0);
}

#[test]
fn device_only_switch_works_from_the_command_line() {
    let d = start();
    let (code, out) = pikko(&d.socket, &["device-only", "on"]);
    assert_eq!(code, 0, "{out}");
    let (code, _) = pikko(&d.socket, &["device-only", "off"]);
    assert_eq!(code, 0);
}

#[test]
fn control_sequences_from_the_daemon_never_reach_the_terminal() {
    let d = start();
    let downloads = d.socket.parent().unwrap().join("fake-home/Downloads");
    // The daemon seeds its pretend home just after it starts listening.
    let seeded = Instant::now() + Duration::from_secs(10);
    while !downloads.join("setup.deb").exists() {
        assert!(Instant::now() < seeded, "fake home was not seeded");
        std::thread::sleep(Duration::from_millis(20));
    }
    let evil = downloads.join("evil\u{1b}[2Jname.iso");
    std::fs::write(&evil, b"x").unwrap();
    let f = std::fs::OpenOptions::new().write(true).open(&evil).unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(60 * 86_400)).unwrap();
    let (code, out) = pikko(&d.socket, &["ask", "free up space"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("evilname.iso"), "{out}");
    assert!(!out.contains('\u{1b}'), "escape character reached the terminal");
}
