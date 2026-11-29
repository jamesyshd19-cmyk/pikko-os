//! Undo history across emptying the recoverable area and across restarts.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use pikko_agent::tools::default_registry;
use pikko_agent::platform::Platform;
use pikko_agent::tools::registry_for;
use pikko_agent::undo::{FakeRunner, FallbackUndo, load_file_snapshots};
use pikko_agent::{Executor, Policy, Submit, Tier, ToolCall};
use serde_json::json;

fn age(path: &Path, days: u64) {
    let f = fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(days * 86_400)).unwrap();
}

struct Env {
    _tmp: tempfile::TempDir,
    home: std::path::PathBuf,
    staging: std::path::PathBuf,
    runner: FakeRunner,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("home");
    fs::create_dir_all(home.join("Downloads")).unwrap();
    fs::write(home.join("Downloads/old.deb"), b"deb-bytes").unwrap();
    age(&home.join("Downloads/old.deb"), 40);
    Env { _tmp: tmp, home, staging: base.join("staging"), runner: FakeRunner::new("fake,backlight,500,50%,1000") }
}

fn executor(e: &Env, policy: Policy) -> Executor {
    let runner: Arc<dyn pikko_agent::undo::CommandRunner> = Arc::new(e.runner.clone());
    let reg = registry_for(Platform::Linux, runner.clone(), e.staging.clone(), Some(e.home.clone()));
    let undo = FallbackUndo::new(e.staging.clone())
        .with_platform(Platform::Linux)
        .with_runner(runner)
        .with_file_roots(pikko_agent::tools::storage::cleanup_roots_for(Platform::Linux, &e.home));
    Executor::new(policy, reg, Box::new(undo))
}

async fn approve(exec: &Executor, tool: &str, args: serde_json::Value) {
    match exec.submit(ToolCall { tool: tool.into(), args }, false).await {
        Submit::NeedsApproval { id, .. } => {
            exec.approve(id).await.unwrap();
        }
        other => panic!("{tool}: {other:?}"),
    }
}

#[tokio::test]
async fn after_emptying_the_area_undo_moves_on_to_older_changes() {
    let e = env();
    let mut policy = Policy::defaults();
    policy.set("display.brightness", Tier::AsksFirst).unwrap();
    let exec = executor(&e, policy);
    approve(&exec, "display.set_brightness", json!({"percent": 80})).await; // older
    approve(&exec, "storage.cleanup", json!({})).await;
    approve(&exec, "storage.empty_staging", json!({})).await;

    let mut restored = None;
    for _ in 0..2 {
        match exec.undo_last().await {
            Ok(msg) => {
                restored = Some(msg);
                break;
            }
            Err(e) => assert!(!e.to_string().is_empty()),
        }
    }
    let msg = restored.expect("undo should reach the brightness change");
    assert!(msg.contains("brightness"), "{msg}");
    let calls = e.runner.calls();
    assert_eq!(calls.last().unwrap(), &vec!["brightnessctl", "set", "50%"]);
    // The deleted-for-good files are never claimed as restored.
    assert!(!e.home.join("Downloads/old.deb").exists());
}

#[tokio::test]
async fn a_conflict_marks_that_entry_unrecoverable_and_undo_moves_on() {
    let e = env();
    let mut policy = Policy::defaults();
    policy.set("display.brightness", Tier::AsksFirst).unwrap();
    let exec = executor(&e, policy);
    approve(&exec, "display.set_brightness", json!({"percent": 80})).await;
    approve(&exec, "storage.cleanup", json!({})).await;
    // The user made a new file where the old one was.
    fs::write(e.home.join("Downloads/old.deb"), b"something new").unwrap();
    let first = exec.undo_last().await.unwrap_err().to_string();
    assert!(first.contains("old.deb"), "{first}");
    // The next undo skips it and restores the older change.
    let second = exec.undo_last().await.unwrap();
    assert!(second.contains("brightness"), "{second}");
}

#[tokio::test]
async fn undo_history_survives_a_restart() {
    let e = env();
    let exec = executor(&e, Policy::defaults());
    approve(&exec, "storage.cleanup", json!({})).await;
    assert!(!e.home.join("Downloads/old.deb").exists());
    drop(exec);

    let again = executor(&e, Policy::defaults());
    again.load_history(load_file_snapshots(&e.staging));
    assert_eq!(again.history().len(), 1);
    let msg = again.undo_last().await.unwrap();
    assert!(msg.starts_with("Put back"), "{msg}");
    assert_eq!(fs::read(e.home.join("Downloads/old.deb")).unwrap(), b"deb-bytes");

    // Once put back, it is not offered again after another restart.
    let third = executor(&e, Policy::defaults());
    third.load_history(load_file_snapshots(&e.staging));
    assert!(third.history().is_empty());
}

#[test]
fn default_registry_still_builds() {
    let _ = default_registry(Arc::new(FakeRunner::new("")), "/tmp/x".into());
}
