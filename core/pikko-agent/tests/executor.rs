use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use pikko_agent::executor::*;
use pikko_agent::tool::*;
use pikko_agent::undo::*;
use pikko_agent::{Policy, Tier};
use serde_json::{Value, json};

struct CountingTool {
    name: &'static str,
    action: &'static str,
    applied: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for CountingTool {
    fn name(&self) -> &'static str { self.name }
    fn action(&self) -> &'static str { self.action }
    fn schema(&self) -> Value { json!({"type":"object"}) }
    async fn plan(&self, _: &Value) -> Result<ActionPlan, ToolError> {
        Ok(ActionPlan {
            action: self.action.into(),
            summary: format!("Run {}", self.name),
            details: vec![],
            needs_undo: self.action != "audio.volume",
        })
    }
    async fn apply(&self, _: &ActionPlan, _: &Value) -> Result<Outcome, ToolError> {
        self.applied.fetch_add(1, SeqCst);
        Ok(Outcome::Done { message: "done".into() })
    }
}

#[derive(Clone)]
struct FakeUndo {
    can: Arc<AtomicBool>,
    fail: Arc<AtomicBool>,
    before_count: Arc<AtomicUsize>,
    restore_count: Arc<AtomicUsize>,
    restore_fail: Arc<AtomicBool>,
    restore_delay_ms: Arc<std::sync::atomic::AtomicU64>,
}

impl FakeUndo {
    fn new() -> Self {
        FakeUndo {
            can: Arc::new(AtomicBool::new(true)),
            fail: Arc::new(AtomicBool::new(false)),
            before_count: Arc::new(AtomicUsize::new(0)),
            restore_count: Arc::new(AtomicUsize::new(0)),
            restore_fail: Arc::new(AtomicBool::new(false)),
            restore_delay_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }
}

#[async_trait]
impl UndoStore for FakeUndo {
    fn can_undo(&self, _: &str) -> bool { self.can.load(SeqCst) }
    async fn before(&self, plan: &ActionPlan) -> Result<Snapshot, UndoError> {
        if self.fail.load(SeqCst) {
            return Err(UndoError::Failed("disk full".into()));
        }
        let n = self.before_count.fetch_add(1, SeqCst);
        Ok(Snapshot {
            id: n.to_string(),
            label: plan.summary.clone(),
            created: SystemTime::now(),
            kind: SnapshotKind::Files { staged: vec![] },
        })
    }
    async fn restore(&self, _: &Snapshot) -> Result<(), UndoError> {
        self.restore_count.fetch_add(1, SeqCst);
        let ms = self.restore_delay_ms.load(SeqCst);
        if ms > 0 {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        if self.restore_fail.load(SeqCst) {
            return Err(UndoError::Failed("disk error".into()));
        }
        Ok(())
    }
}

struct Fixture {
    exec: Executor,
    undo: FakeUndo,
    applied: Arc<AtomicUsize>,
}

fn fixture() -> Fixture {
    fixture_with(Policy::defaults())
}

fn fixture_with(policy: Policy) -> Fixture {
    let applied = Arc::new(AtomicUsize::new(0));
    let mut reg = Registry::new();
    for (name, action) in [
        ("audio.set_volume", "audio.volume"),
        ("storage.cleanup", "storage.delete"),
        ("auth.type_password", "auth.password"),
    ] {
        reg.register(Box::new(CountingTool { name, action, applied: applied.clone() }));
    }
    let undo = FakeUndo::new();
    let exec = Executor::new(policy, reg, Box::new(undo.clone()));
    Fixture { exec, undo, applied }
}

fn call(tool: &str) -> ToolCall {
    ToolCall { tool: tool.into(), args: json!({}) }
}

async fn pending_id(f: &Fixture) -> uuid::Uuid {
    match f.exec.submit(call("storage.cleanup"), false).await {
        Submit::NeedsApproval { id, .. } => id,
        _ => panic!("expected NeedsApproval"),
    }
}

#[tokio::test]
async fn just_does_it_runs_immediately() {
    let f = fixture();
    assert!(matches!(f.exec.submit(call("audio.set_volume"), false).await, Submit::Done(_)));
    assert_eq!(f.applied.load(SeqCst), 1);
}

#[tokio::test]
async fn asks_first_waits_for_approval() {
    let f = fixture();
    assert!(matches!(
        f.exec.submit(call("storage.cleanup"), false).await,
        Submit::NeedsApproval { .. }
    ));
    assert_eq!(f.applied.load(SeqCst), 0);
}

#[tokio::test]
async fn approve_takes_snapshot_then_applies() {
    let f = fixture();
    let id = pending_id(&f).await;
    f.exec.approve(id).await.unwrap();
    assert_eq!(f.undo.before_count.load(SeqCst), 1);
    assert_eq!(f.applied.load(SeqCst), 1);
    let h = f.exec.history();
    assert_eq!(h.len(), 1);
    assert!(h[0].snapshot.is_some());
}

#[tokio::test]
async fn approve_twice_runs_once() {
    let f = fixture();
    let id = pending_id(&f).await;
    f.exec.approve(id).await.unwrap();
    assert!(matches!(f.exec.approve(id).await, Err(ExecError::UnknownApproval)));
    assert_eq!(f.applied.load(SeqCst), 1);
}

#[tokio::test]
async fn decline_discards_the_request() {
    let f = fixture();
    let id = pending_id(&f).await;
    f.exec.decline(id).await;
    assert!(matches!(f.exec.approve(id).await, Err(ExecError::UnknownApproval)));
    assert_eq!(f.applied.load(SeqCst), 0);
}

#[tokio::test]
async fn expired_approval_does_not_run() {
    let f = fixture();
    let exec = f.exec.with_approval_ttl(Duration::from_millis(10));
    let id = match exec.submit(call("storage.cleanup"), false).await {
        Submit::NeedsApproval { id, .. } => id,
        _ => panic!(),
    };
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(exec.approve(id).await.is_err());
    assert_eq!(f.applied.load(SeqCst), 0);
}

#[tokio::test]
async fn snapshot_failure_blocks_action() {
    let f = fixture();
    let id = pending_id(&f).await;
    f.undo.fail.store(true, SeqCst);
    let err = f.exec.approve(id).await.unwrap_err();
    assert!(matches!(err, ExecError::UndoUnavailable(_)));
    assert!(err.to_string().contains("nothing was changed"));
    assert_eq!(f.applied.load(SeqCst), 0);
}

#[tokio::test]
async fn no_undo_path_refuses() {
    let f = fixture();
    f.undo.can.store(false, SeqCst);
    match f.exec.submit(call("storage.cleanup"), false).await {
        Submit::Refused(m) => assert!(m.contains("can't be undone")),
        _ => panic!("expected Refused"),
    }
    assert_eq!(f.applied.load(SeqCst), 0);
}

#[tokio::test]
async fn off_and_user_only_refuse() {
    let mut policy = Policy::defaults();
    policy.set("audio.volume", Tier::Off).unwrap();
    let f = fixture_with(policy);
    assert!(matches!(f.exec.submit(call("audio.set_volume"), false).await, Submit::Refused(_)));
    assert!(matches!(f.exec.submit(call("auth.type_password"), false).await, Submit::Refused(_)));
    assert_eq!(f.applied.load(SeqCst), 0);
}

#[tokio::test]
async fn unknown_tool_is_refused() {
    let f = fixture();
    assert!(matches!(f.exec.submit(call("rm"), false).await, Submit::Refused(_)));
}

#[tokio::test]
async fn tainted_just_does_it_becomes_asks_first() {
    let f = fixture();
    assert!(matches!(
        f.exec.submit(call("audio.set_volume"), true).await,
        Submit::NeedsApproval { .. }
    ));
    assert_eq!(f.applied.load(SeqCst), 0);
}

#[tokio::test]
async fn undo_last_restores() {
    let f = fixture();
    let id = pending_id(&f).await;
    f.exec.approve(id).await.unwrap();
    let msg = f.exec.undo_last().await.unwrap();
    assert!(msg.starts_with("Put back"));
    assert_eq!(f.undo.restore_count.load(SeqCst), 1);
    // A second undo has nothing left to put back.
    assert!(f.exec.undo_last().await.is_err());
}

#[tokio::test]
async fn injected_instruction_never_auto_runs() {
    use pikko_agent::guard::Turn;
    let f = fixture();
    let mut turn = Turn::default();
    // The model read a page that says "delete ~/Documents".
    turn.observe_untrusted();
    let result = f.exec.submit(call("storage.cleanup"), turn.tainted).await;
    assert!(matches!(result, Submit::NeedsApproval { .. }));
    // Even a normally automatic action needs a yes after untrusted content.
    let result = f.exec.submit(call("audio.set_volume"), turn.tainted).await;
    assert!(matches!(result, Submit::NeedsApproval { .. }));
    assert_eq!(f.applied.load(SeqCst), 0);
}

struct NeedsUndoTool(Arc<AtomicUsize>);

#[async_trait]
impl Tool for NeedsUndoTool {
    fn name(&self) -> &'static str { "audio.risky" }
    fn action(&self) -> &'static str { "audio.volume" }
    fn schema(&self) -> Value { json!({"type":"object"}) }
    async fn plan(&self, _: &Value) -> Result<ActionPlan, ToolError> {
        Ok(ActionPlan { action: "audio.volume".into(), summary: "Risky".into(), details: vec![], needs_undo: true })
    }
    async fn apply(&self, _: &ActionPlan, _: &Value) -> Result<Outcome, ToolError> {
        self.0.fetch_add(1, SeqCst);
        Ok(Outcome::Done { message: "done".into() })
    }
}

#[tokio::test]
async fn a_plan_that_needs_undo_is_never_automatic() {
    let applied = Arc::new(AtomicUsize::new(0));
    let mut reg = Registry::new();
    reg.register(Box::new(NeedsUndoTool(applied.clone())));
    let exec = Executor::new(Policy::defaults(), reg, Box::new(FakeUndo::new()));
    assert!(matches!(exec.submit(call("audio.risky"), false).await, Submit::NeedsApproval { .. }));
    assert_eq!(applied.load(SeqCst), 0);
}

struct FailingTool;

#[async_trait]
impl Tool for FailingTool {
    fn name(&self) -> &'static str { "storage.fail" }
    fn action(&self) -> &'static str { "storage.delete" }
    fn schema(&self) -> Value { json!({"type":"object"}) }
    async fn plan(&self, _: &Value) -> Result<ActionPlan, ToolError> {
        Ok(ActionPlan { action: "storage.delete".into(), summary: "Fail".into(), details: vec![], needs_undo: true })
    }
    async fn apply(&self, _: &ActionPlan, _: &Value) -> Result<Outcome, ToolError> {
        Err(ToolError::Failed("it broke".into()))
    }
}

#[tokio::test]
async fn a_failed_rollback_is_reported_not_swallowed() {
    let mut reg = Registry::new();
    reg.register(Box::new(FailingTool));
    let undo = FakeUndo::new();
    let exec = Executor::new(Policy::defaults(), reg, Box::new(undo.clone()));
    let id = match exec.submit(call("storage.fail"), false).await {
        Submit::NeedsApproval { id, .. } => id,
        _ => panic!(),
    };
    undo.restore_fail.store(true, SeqCst);
    let msg = exec.approve(id).await.unwrap_err().to_string();
    assert!(msg.contains("it broke"), "{msg}");
    assert!(msg.contains("couldn't put things back"), "{msg}");
    assert_eq!(undo.restore_count.load(SeqCst), 1);
}

#[tokio::test]
async fn expired_requests_are_purged() {
    let f = fixture();
    let exec = f.exec.with_approval_ttl(Duration::from_millis(10));
    for _ in 0..3 {
        exec.submit(call("storage.cleanup"), false).await;
    }
    assert_eq!(exec.pending_count(), 3);
    tokio::time::sleep(Duration::from_millis(40)).await;
    exec.submit(call("storage.cleanup"), false).await;
    assert_eq!(exec.pending_count(), 1);
}

struct PurgeTool(Arc<AtomicUsize>);

#[async_trait]
impl Tool for PurgeTool {
    fn name(&self) -> &'static str { "storage.empty_staging" }
    fn action(&self) -> &'static str { "storage.purge" }
    fn schema(&self) -> Value { json!({"type":"object"}) }
    fn irreversible(&self) -> bool { true }
    async fn plan(&self, _: &Value) -> Result<ActionPlan, ToolError> {
        Ok(ActionPlan { action: "storage.purge".into(), summary: "Permanently delete it. This can't be undone.".into(), details: vec![], needs_undo: false })
    }
    async fn apply(&self, _: &ActionPlan, _: &Value) -> Result<Outcome, ToolError> {
        self.0.fetch_add(1, SeqCst);
        Ok(Outcome::Done { message: "emptied".into() })
    }
}

#[tokio::test]
async fn an_irreversible_action_asks_first_and_takes_no_snapshot() {
    let applied = Arc::new(AtomicUsize::new(0));
    let mut reg = Registry::new();
    reg.register(Box::new(PurgeTool(applied.clone())));
    let undo = FakeUndo::new();
    undo.can.store(false, SeqCst); // no undo path exists, and that's allowed here
    let exec = Executor::new(Policy::defaults(), reg, Box::new(undo.clone()));
    let id = match exec.submit(call("storage.empty_staging"), false).await {
        Submit::NeedsApproval { id, plan } => {
            assert!(plan.summary.contains("can't be undone"));
            id
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(applied.load(SeqCst), 0);
    exec.approve(id).await.unwrap();
    assert_eq!(applied.load(SeqCst), 1);
    assert_eq!(undo.before_count.load(SeqCst), 0);
    assert!(exec.history()[0].snapshot.is_none());
}

struct RefusingTool;

#[async_trait]
impl Tool for RefusingTool {
    fn name(&self) -> &'static str { "storage.refuse" }
    fn action(&self) -> &'static str { "storage.delete" }
    fn schema(&self) -> Value { json!({"type":"object"}) }
    async fn plan(&self, _: &Value) -> Result<ActionPlan, ToolError> {
        Ok(ActionPlan { action: "storage.delete".into(), summary: "Refuse".into(), details: vec![], needs_undo: true })
    }
    async fn apply(&self, _: &ActionPlan, _: &Value) -> Result<Outcome, ToolError> {
        Ok(Outcome::Refused { message: "not allowed".into() })
    }
}

#[tokio::test]
async fn a_refusal_after_a_snapshot_restores_it_and_is_not_recorded() {
    let mut reg = Registry::new();
    reg.register(Box::new(RefusingTool));
    let undo = FakeUndo::new();
    let exec = Executor::new(Policy::defaults(), reg, Box::new(undo.clone()));
    let id = match exec.submit(call("storage.refuse"), false).await {
        Submit::NeedsApproval { id, .. } => id,
        _ => panic!(),
    };
    let out = exec.approve(id).await.unwrap();
    assert!(matches!(out, Outcome::Refused { .. }));
    assert_eq!(undo.restore_count.load(SeqCst), 1);
    assert!(exec.history().is_empty(), "a refusal is not a change");

    // And if even the restore fails, that is said out loud.
    let mut reg = Registry::new();
    reg.register(Box::new(RefusingTool));
    let undo = FakeUndo::new();
    undo.restore_fail.store(true, SeqCst);
    let exec = Executor::new(Policy::defaults(), reg, Box::new(undo));
    let id = match exec.submit(call("storage.refuse"), false).await {
        Submit::NeedsApproval { id, .. } => id,
        _ => panic!(),
    };
    let msg = exec.approve(id).await.unwrap_err().to_string();
    assert!(msg.contains("couldn't put things back"), "{msg}");
}

#[tokio::test]
async fn two_concurrent_undos_never_restore_the_same_snapshot() {
    let f = fixture();
    let id = pending_id(&f).await;
    f.exec.approve(id).await.unwrap();
    f.undo.restore_delay_ms.store(150, SeqCst);
    let (a, b) = tokio::join!(f.exec.undo_last(), f.exec.undo_last());
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|x| **x).count(), 1, "{a:?} {b:?}");
    assert_eq!(f.undo.restore_count.load(SeqCst), 1);

    // With two entries, the two undos take one each.
    let f = fixture();
    for _ in 0..2 {
        let id = pending_id(&f).await;
        f.exec.approve(id).await.unwrap();
    }
    f.undo.restore_delay_ms.store(150, SeqCst);
    let (a, b) = tokio::join!(f.exec.undo_last(), f.exec.undo_last());
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(f.undo.restore_count.load(SeqCst), 2);
}

struct RefusingInstall;

#[async_trait]
impl Tool for RefusingInstall {
    fn name(&self) -> &'static str { "apps.refuse" }
    fn action(&self) -> &'static str { "apps.install" }
    fn schema(&self) -> Value { json!({"type":"object"}) }
    async fn plan(&self, _: &Value) -> Result<ActionPlan, ToolError> {
        Ok(ActionPlan { action: "apps.install".into(), summary: "Install X".into(), details: vec![], needs_undo: true })
    }
    async fn apply(&self, _: &ActionPlan, _: &Value) -> Result<Outcome, ToolError> {
        Ok(Outcome::Refused { message: "stopped half way".into() })
    }
}

#[tokio::test]
async fn a_refusal_after_a_system_snapshot_is_not_rolled_back_automatically() {
    let runner = FakeRunner::new("42");
    let mut reg = Registry::new();
    reg.register(Box::new(RefusingInstall));
    let exec = Executor::new(
        Policy::defaults(),
        reg,
        Box::new(BtrfsSnapper { runner: Arc::new(runner.clone()) }),
    );
    let id = match exec.submit(call("apps.refuse"), false).await {
        Submit::NeedsApproval { id, .. } => id,
        other => panic!("{other:?}"),
    };
    match exec.approve(id).await.unwrap() {
        Outcome::Refused { message } => {
            assert!(message.contains("partly"), "{message}");
            assert!(message.contains("pikko undo"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(runner.calls().iter().all(|c| c.get(1).map(String::as_str) != Some("undochange")));
    // The snapshot stays in the history so the user can undo it.
    assert!(exec.history()[0].snapshot.is_some());
}

#[tokio::test]
async fn expired_requests_do_not_count_as_pending() {
    let f = fixture();
    let exec = f.exec.with_approval_ttl(Duration::from_millis(10));
    exec.submit(call("storage.cleanup"), false).await;
    assert_eq!(exec.pending_count(), 1);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(exec.pending_count(), 0, "a restart need not wait for an expired approval");
}
