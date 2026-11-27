use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use async_trait::async_trait;
use pikko_agent::ipc::{Request, Response};
use pikko_agent::model::{ChatClient, ModelChooser, ModelError, Msg, Reply, SpendTracker};
use pikko_agent::secrets::MemoryStore;
use pikko_agent::service::Service;
use pikko_agent::tool::*;
use pikko_agent::undo::FallbackUndo;
use pikko_agent::{Executor, Policy};
use serde_json::{Value, json};

struct ScriptedModel(Vec<ToolCall>);

#[async_trait]
impl ChatClient for ScriptedModel {
    async fn chat(&self, _: &[Msg], _: &[Value]) -> Result<Reply, ModelError> {
        Ok(Reply::ToolCalls(self.0.clone()))
    }
}

struct Tool1 {
    name: &'static str,
    action: &'static str,
    reads: bool,
    ran: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for Tool1 {
    fn name(&self) -> &'static str { self.name }
    fn action(&self) -> &'static str { self.action }
    fn schema(&self) -> Value { json!({"type":"object"}) }
    fn reads_untrusted(&self) -> bool { self.reads }
    async fn plan(&self, _: &Value) -> Result<ActionPlan, ToolError> {
        Ok(ActionPlan { action: self.action.into(), summary: format!("Run {}", self.name), details: vec![], needs_undo: false })
    }
    async fn apply(&self, _: &ActionPlan, _: &Value) -> Result<Outcome, ToolError> {
        self.ran.fetch_add(1, SeqCst);
        Ok(Outcome::Done { message: format!("did {}", self.name) })
    }
}

fn service(calls: Vec<ToolCall>, ran: &Arc<AtomicUsize>) -> Service {
    let mut reg = Registry::new();
    for (name, action, reads) in [
        ("page.read", "display.read", true),
        ("audio.set_volume", "audio.volume", false),
        ("audio.mute", "audio.volume", false),
    ] {
        reg.register(Box::new(Tool1 { name, action, reads, ran: ran.clone() }));
    }
    let undo = FallbackUndo::new("/tmp/pikko-service-test".into());
    Service {
        executor: Executor::new(Policy::defaults(), reg, Box::new(undo)),
        chooser: ModelChooser::new(
            Arc::new(ScriptedModel(calls)),
            "http://127.0.0.1:1/v1".into(),
            "m".into(),
            Arc::new(MemoryStore::default()),
            Arc::new(SpendTracker::new(0.0)),
        ),
        policy_path: None,
        device_only_path: None,
    }
}

fn call(tool: &str) -> ToolCall {
    ToolCall { tool: tool.into(), args: json!({"percent": 10}) }
}

#[tokio::test]
async fn a_call_after_reading_untrusted_content_needs_approval() {
    let ran = Arc::new(AtomicUsize::new(0));
    let svc = service(vec![call("page.read"), call("audio.set_volume")], &ran);
    let resp = svc.handle(Request::Ask { text: "why is my laptop slow".into() }).await;
    assert!(matches!(resp, Response::NeedsApproval { .. }), "{resp:?}");
    assert_eq!(ran.load(SeqCst), 1, "only the page read ran");
}

#[tokio::test]
async fn without_a_reading_tool_the_same_call_runs_directly() {
    let ran = Arc::new(AtomicUsize::new(0));
    let svc = service(vec![call("audio.set_volume")], &ran);
    let resp = svc.handle(Request::Ask { text: "why is my laptop slow".into() }).await;
    assert!(matches!(resp, Response::Done { .. }), "{resp:?}");
}

#[tokio::test]
async fn calls_after_one_that_needs_approval_are_reported_not_dropped() {
    let ran = Arc::new(AtomicUsize::new(0));
    let svc = service(vec![call("page.read"), call("audio.set_volume"), call("audio.mute")], &ran);
    match svc.handle(Request::Ask { text: "why is my laptop slow".into() }).await {
        Response::NeedsApproval { not_run, .. } => {
            assert_eq!(not_run, vec!["audio.mute".to_string()]);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn device_only_can_be_switched_over_the_socket() {
    let ran = Arc::new(AtomicUsize::new(0));
    let svc = service(vec![], &ran);
    assert!(!svc.chooser.is_device_only());
    let resp = svc.handle(Request::SetDeviceOnly { on: true }).await;
    assert!(matches!(resp, Response::Done { .. }));
    assert!(svc.chooser.is_device_only());
    svc.handle(Request::SetDeviceOnly { on: false }).await;
    assert!(!svc.chooser.is_device_only());
}

#[test]
fn new_requests_round_trip() {
    for r in [Request::EmptyStaging, Request::SetDeviceOnly { on: true }] {
        let line = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), r);
    }
}

#[tokio::test]
async fn safe_mode_is_only_cleared_by_the_users_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("policy.toml");
    std::fs::write(&path, "not [valid").unwrap();
    let (policy, notice) = pikko_agent::tier::load_policy(&path);
    assert!(notice.is_some());
    let ran = Arc::new(AtomicUsize::new(0));
    let mut svc = service(vec![], &ran);
    svc.executor = {
        let mut reg = Registry::new();
        reg.register(Box::new(Tool1 { name: "audio.set_volume", action: "audio.volume", reads: false, ran: ran.clone() }));
        Executor::new(policy, reg, Box::new(FallbackUndo::new(dir.path().join("staging"))))
    };
    svc.policy_path = Some(path.clone());
    let ask = || Request::Ask { text: "set volume to 30%".into() };
    assert!(matches!(svc.handle(ask()).await, Response::NeedsApproval { .. }));
    // Changing a setting does not end safe mode.
    svc.handle(Request::SetTier { action: "audio.volume".into(), tier: pikko_agent::Tier::JustDoesIt }).await;
    assert!(matches!(svc.handle(ask()).await, Response::NeedsApproval { .. }));
    // Confirming does, and it is saved.
    assert!(matches!(svc.handle(Request::ClearSafeMode).await, Response::Done { .. }));
    assert!(matches!(svc.handle(ask()).await, Response::Done { .. }));
    assert!(!pikko_agent::tier::load_policy(&path).0.is_safe_mode());
}

#[tokio::test]
async fn device_only_survives_a_restart() {
    use pikko_agent::service::load_device_only;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("device_only");
    assert!(!load_device_only(&file));

    let ran = Arc::new(AtomicUsize::new(0));
    let mut svc = service(vec![], &ran);
    svc.device_only_path = Some(file.clone());
    svc.handle(Request::SetDeviceOnly { on: true }).await;

    // A new process: everything is rebuilt from disk.
    let cloud = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&cloud).await;
    let store = MemoryStore::default();
    pikko_agent::secrets::SecretStore::set(&store, pikko_agent::model::OPENROUTER_KEY, "k").unwrap();
    let mut reborn = service(vec![], &ran);
    reborn.chooser = ModelChooser::new(
        Arc::new(ScriptedModel(vec![])),
        format!("{}/v1", cloud.uri()),
        "m".into(),
        Arc::new(store),
        Arc::new(SpendTracker::new(5.0)),
    );
    reborn.chooser.set_device_only(load_device_only(&file));
    assert!(reborn.chooser.is_device_only());
    let resp = reborn.handle(Request::Ask { text: "make 3 slides about my bakery".into() }).await;
    assert!(!matches!(resp, Response::Error { .. }), "{resp:?}");

    // Turning it off is remembered too.
    svc.handle(Request::SetDeviceOnly { on: false }).await;
    assert!(!load_device_only(&file));
}

#[tokio::test]
async fn at_most_five_calls_run_per_reply_and_the_rest_are_reported() {
    let ran = Arc::new(AtomicUsize::new(0));
    let calls: Vec<ToolCall> = (0..7).map(|_| call("audio.set_volume")).collect();
    let svc = service(calls, &ran);
    match svc.handle(Request::Ask { text: "why is my laptop slow".into() }).await {
        Response::Done { message } => {
            assert!(message.to_lowercase().contains("not run"), "{message}");
            assert!(message.contains('2'), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ran.load(SeqCst), 5);
}

#[tokio::test]
async fn a_garbled_device_only_file_fails_closed() {
    use pikko_agent::service::load_device_only;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("device_only");
    assert!(!load_device_only(&file), "no file means the default (off)");
    std::fs::write(&file, "off\n").unwrap();
    assert!(!load_device_only(&file), "a clear off is respected");
    for junk in [&b"\xff\xfe\x00"[..], b"maybe", b"", b"onn"] {
        std::fs::write(&file, junk).unwrap();
        assert!(load_device_only(&file), "{junk:?} must mean on");
    }
    // A path that can't be read as a file at all is also treated as on.
    assert!(load_device_only(dir.path()));

    std::fs::write(&file, b"\xff\xfe").unwrap();
    let cloud = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&cloud).await;
    let store = MemoryStore::default();
    pikko_agent::secrets::SecretStore::set(&store, pikko_agent::model::OPENROUTER_KEY, "k").unwrap();
    let ran = Arc::new(AtomicUsize::new(0));
    let mut svc = service(vec![], &ran);
    svc.chooser = ModelChooser::new(
        Arc::new(ScriptedModel(vec![])),
        format!("{}/v1", cloud.uri()),
        "m".into(),
        Arc::new(store),
        Arc::new(SpendTracker::new(5.0)),
    );
    svc.chooser.set_device_only(load_device_only(&file));
    svc.handle(Request::Ask { text: "make 3 slides about my bakery".into() }).await;
}

#[tokio::test]
async fn over_cap_calls_are_reported_even_when_approval_ends_the_loop() {
    let ran = Arc::new(AtomicUsize::new(0));
    let mut calls = vec![call("page.read")];
    calls.extend((0..6).map(|_| call("audio.set_volume")));
    let svc = service(calls, &ran);
    match svc.handle(Request::Ask { text: "why is my laptop slow".into() }).await {
        Response::NeedsApproval { not_run, .. } => {
            // 7 calls: 5 considered, 1 asked about, 4 held back + 2 over the cap... all 5 others listed.
            assert_eq!(not_run.len(), 5, "{not_run:?}");
        }
        other => panic!("{other:?}"),
    }
}
