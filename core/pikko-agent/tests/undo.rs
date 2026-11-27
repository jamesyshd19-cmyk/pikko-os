use std::fs;
use std::sync::Arc;

use pikko_agent::tool::ActionPlan;
use pikko_agent::undo::*;

fn plan(action: &str, summary: &str, details: Vec<String>) -> ActionPlan {
    ActionPlan { action: action.into(), summary: summary.into(), details, needs_undo: true }
}

#[tokio::test]
async fn fallback_stages_and_restores_files() {
    let tmp = tempfile::tempdir().unwrap();
    let downloads = tmp.path().join("Downloads");
    fs::create_dir_all(&downloads).unwrap();
    let file = downloads.join("a.zip");
    fs::write(&file, b"zip-bytes").unwrap();

    let store = FallbackUndo::new(tmp.path().join("staging"));
    let snap = store
        .before(&plan("storage.delete", "Free up space", vec![file.display().to_string()]))
        .await
        .unwrap();
    assert!(!file.exists(), "file should have moved into staging");
    match &snap.kind {
        SnapshotKind::Files { staged } => {
            assert_eq!(staged.len(), 1);
            assert!(staged[0].1.exists());
        }
        other => panic!("unexpected kind {other:?}"),
    }
    store.restore(&snap).await.unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"zip-bytes");
}

#[tokio::test]
async fn fallback_refuses_paths_with_dotdot() {
    let tmp = tempfile::tempdir().unwrap();
    let store = FallbackUndo::new(tmp.path().join("staging"));
    let bad = format!("{}/x/../y", tmp.path().display());
    assert!(store.before(&plan("storage.delete", "x", vec![bad])).await.is_err());
}

#[test]
fn fallback_cannot_undo_app_install() {
    let store = FallbackUndo::new("/tmp/none".into());
    assert!(!store.can_undo("apps.install"));
    assert!(store.can_undo("storage.delete"));
    assert!(store.can_undo("display.brightness"));
    assert!(store.can_undo("audio.volume"));
}

#[tokio::test]
async fn fallback_remembers_previous_setting() {
    let runner = FakeRunner::new("Volume: 0.35");
    let store = FallbackUndo::new("/tmp/none".into()).with_runner(Arc::new(runner.clone()));
    let snap = store.before(&plan("audio.volume", "Set volume", vec![])).await.unwrap();
    match &snap.kind {
        SnapshotKind::Setting { key, previous } => {
            assert_eq!(key, "audio.volume");
            assert_eq!(previous, "35");
        }
        other => panic!("unexpected kind {other:?}"),
    }
    store.restore(&snap).await.unwrap();
    let calls = runner.calls();
    assert_eq!(calls.last().unwrap(), &vec!["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "0.35"]);
}

#[tokio::test]
async fn snapper_uses_fixed_argv() {
    let runner = FakeRunner::new("42");
    let snapper = BtrfsSnapper { runner: Box::new(runner.clone()) };
    let snap = snapper.before(&plan("storage.delete", "Free up space", vec![])).await.unwrap();
    assert_eq!(
        runner.calls()[0],
        vec!["snapper", "create", "--print-number", "--description", "Before: Free up space"]
    );
    snapper.restore(&snap).await.unwrap();
    assert_eq!(runner.calls()[1], vec!["snapper", "undochange", "42..0"]);
}
