use std::sync::Arc;
use std::time::{Duration, SystemTime};

use pikko_agent::ToolCall;
use pikko_agent::model::*;
use pikko_agent::router::Route;
use pikko_agent::secrets::{MemoryStore, SecretStore};
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn text_reply(text: &str) -> serde_json::Value {
    json!({"choices":[{"message":{"role":"assistant","content":text}}]})
}

async fn server_with(template: ResponseTemplate) -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v1/chat/completions")).respond_with(template).mount(&s).await;
    s
}

fn url(s: &MockServer) -> String {
    format!("{}/v1", s.uri())
}

fn msgs() -> Vec<Msg> {
    vec![Msg::user("hello")]
}

fn chooser(local: &MockServer, cloud: &MockServer, key: Option<&str>, cap: f64) -> ModelChooser {
    let store = MemoryStore::default();
    if let Some(k) = key {
        store.set(OPENROUTER_KEY, k).unwrap();
    }
    ModelChooser::new(
        Arc::new(OpenAiCompatClient::local(url(local), "local-model")),
        url(cloud),
        "cloud-model".into(),
        Arc::new(store),
        Arc::new(SpendTracker::new(cap)),
    )
}

#[tokio::test]
async fn parses_tool_calls() {
    let body = json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[
        {"id":"c1","type":"function","function":{"name":"audio__set_volume","arguments":"{\"percent\":30}"}}]}}]});
    let s = server_with(ResponseTemplate::new(200).set_body_json(body)).await;
    let c = OpenAiCompatClient::local(url(&s), "m");
    match c.chat(&msgs(), &[]).await.unwrap() {
        Reply::ToolCalls(calls) => assert_eq!(
            calls,
            vec![ToolCall { tool: "audio.set_volume".into(), args: json!({"percent": 30}) }]
        ),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn sends_bearer_key_and_masks_secrets() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer test-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(text_reply("ok")))
        .expect(1)
        .mount(&s)
        .await;
    let c = OpenAiCompatClient::cloud(url(&s), "m", "test-key".into(), Arc::new(SpendTracker::new(5.0)));
    let planted = concat!("ghp_", "abcdefghijklmnopqrstuvwxyz0123456789");
    c.chat(&[Msg::user(&format!("my token is {planted}"))], &[]).await.unwrap();
    let body = String::from_utf8(s.received_requests().await.unwrap()[0].body.clone()).unwrap();
    assert!(body.contains("[hidden]"));
    assert!(!body.contains("ghp_"));
}

#[tokio::test]
async fn records_cost_from_usage() {
    let body = json!({"choices":[{"message":{"content":"hi"}}],"usage":{"cost":0.25}});
    let s = server_with(ResponseTemplate::new(200).set_body_json(body)).await;
    let spend = Arc::new(SpendTracker::new(1.0));
    let c = OpenAiCompatClient::cloud(url(&s), "m", "k".into(), spend.clone());
    c.chat(&msgs(), &[]).await.unwrap();
    assert!((spend.remaining() - 0.75).abs() < 1e-9);
}

#[test]
fn spend_resets_each_month() {
    let t = SpendTracker::new(2.0);
    let nov = SystemTime::UNIX_EPOCH + Duration::from_secs(1_795_000_000); // late Nov 2026
    let dec = nov + Duration::from_secs(20 * 86_400);
    t.record_at(1.5, nov);
    assert!((t.remaining_at(nov) - 0.5).abs() < 1e-9);
    assert!((t.remaining_at(dec) - 2.0).abs() < 1e-9);
}

#[tokio::test]
async fn cloud_is_used_when_everything_is_fine() {
    let local = server_with(ResponseTemplate::new(200).set_body_json(text_reply("local"))).await;
    let cloud = server_with(ResponseTemplate::new(200).set_body_json(text_reply("cloud"))).await;
    let c = chooser(&local, &cloud, Some("k"), 5.0);
    let (reply, used, notice) = c.chat_routed(Route::Cloud, &msgs(), &[]).await.unwrap();
    assert!(matches!(reply, Reply::Text(t) if t == "cloud"));
    assert_eq!(used, Used::Cloud);
    assert!(notice.is_none());
}

#[tokio::test]
async fn cloud_down_falls_back_to_local() {
    let local = server_with(ResponseTemplate::new(200).set_body_json(text_reply("local"))).await;
    let cloud = server_with(ResponseTemplate::new(503)).await;
    let c = chooser(&local, &cloud, Some("k"), 5.0);
    let (reply, used, notice) = c.chat_routed(Route::Cloud, &msgs(), &[]).await.unwrap();
    assert!(matches!(reply, Reply::Text(t) if t == "local"));
    assert_eq!(used, Used::Local);
    assert!(notice.unwrap().contains("couldn't reach"));
}

#[tokio::test]
async fn missing_key_falls_back_to_local() {
    let local = server_with(ResponseTemplate::new(200).set_body_json(text_reply("local"))).await;
    let cloud = server_with(ResponseTemplate::new(200).set_body_json(text_reply("cloud"))).await;
    let c = chooser(&local, &cloud, None, 5.0);
    let (_, used, notice) = c.chat_routed(Route::Cloud, &msgs(), &[]).await.unwrap();
    assert_eq!(used, Used::Local);
    assert!(notice.unwrap().contains("add your OpenRouter key"));
}

#[tokio::test]
async fn cap_reached_falls_back_to_local() {
    let local = server_with(ResponseTemplate::new(200).set_body_json(text_reply("local"))).await;
    let cloud = server_with(ResponseTemplate::new(200).set_body_json(text_reply("cloud"))).await;
    let c = chooser(&local, &cloud, Some("k"), 0.0);
    let (_, used, notice) = c.chat_routed(Route::Cloud, &msgs(), &[]).await.unwrap();
    assert_eq!(used, Used::Local);
    assert!(notice.unwrap().contains("monthly limit"));
}

#[tokio::test]
async fn device_only_never_calls_cloud() {
    let local = server_with(ResponseTemplate::new(200).set_body_json(text_reply("local"))).await;
    let cloud = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&cloud).await;
    let c = chooser(&local, &cloud, Some("k"), 5.0);
    c.set_device_only(true);
    let (_, used, _) = c.chat_routed(Route::Cloud, &msgs(), &[]).await.unwrap();
    assert_eq!(used, Used::Local);
}

#[tokio::test]
async fn unreachable_local_gives_plain_message() {
    let cloud = server_with(ResponseTemplate::new(200)).await;
    let c = ModelChooser::new(
        Arc::new(OpenAiCompatClient::local("http://127.0.0.1:1/v1".into(), "m")),
        url(&cloud),
        "m".into(),
        Arc::new(MemoryStore::default()),
        Arc::new(SpendTracker::new(1.0)),
    );
    let err = c.chat_routed(Route::Local, &msgs(), &[]).await.unwrap_err();
    assert!(err.to_string().contains("on this device"));
}
