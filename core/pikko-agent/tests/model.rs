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

#[tokio::test]
async fn cloud_requests_ask_for_usage_and_local_ones_do_not() {
    let s = server_with(ResponseTemplate::new(200).set_body_json(text_reply("ok"))).await;
    let cloud = OpenAiCompatClient::cloud(url(&s), "m", "k".into(), Arc::new(SpendTracker::new(5.0)));
    cloud.chat(&msgs(), &[]).await.unwrap();
    let local = OpenAiCompatClient::local(url(&s), "m");
    local.chat(&msgs(), &[]).await.unwrap();
    let reqs = s.received_requests().await.unwrap();
    let body = |i: usize| serde_json::from_slice::<serde_json::Value>(&reqs[i].body).unwrap();
    assert_eq!(body(0)["usage"], json!({"include": true}));
    assert!(body(1).get("usage").is_none());
}

#[tokio::test]
async fn missing_cost_is_estimated_from_tokens() {
    let reply = json!({"choices":[{"message":{"content":"hi"}}],"usage":{"total_tokens":1000}});
    let s = server_with(ResponseTemplate::new(200).set_body_json(reply)).await;
    let spend = Arc::new(SpendTracker::new(1.0));
    let c = OpenAiCompatClient::cloud(url(&s), "m", "k".into(), spend.clone());
    c.chat(&msgs(), &[]).await.unwrap();
    assert!((spend.remaining() - 0.99).abs() < 1e-9, "{}", spend.remaining());
}

#[tokio::test]
async fn fallback_price_is_configurable_and_zero_cost_is_not_trusted() {
    let reply = json!({"choices":[{"message":{"content":"hi"}}],"usage":{"cost":0,"prompt_tokens":600,"completion_tokens":400}});
    let s = server_with(ResponseTemplate::new(200).set_body_json(reply)).await;
    let spend = Arc::new(SpendTracker::new(10.0));
    let c = OpenAiCompatClient::cloud(url(&s), "m", "k".into(), spend.clone()).with_fallback_price(0.001);
    c.chat(&msgs(), &[]).await.unwrap();
    assert!((spend.remaining() - 9.0).abs() < 1e-9, "{}", spend.remaining());
}

#[tokio::test]
async fn no_usage_at_all_still_records_something() {
    let s = server_with(ResponseTemplate::new(200).set_body_json(text_reply("a fairly long answer indeed"))).await;
    let spend = Arc::new(SpendTracker::new(1.0));
    let c = OpenAiCompatClient::cloud(url(&s), "m", "k".into(), spend.clone());
    c.chat(&msgs(), &[]).await.unwrap();
    assert!(spend.remaining() < 1.0);
}

#[tokio::test]
async fn a_corrupt_spend_file_pauses_the_cloud_instead_of_resetting() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("spend.json");
    std::fs::write(&file, "{ this is not json").unwrap();
    let spend = Arc::new(SpendTracker::with_file(5.0, file.clone()));
    assert!(spend.is_corrupt());
    assert_eq!(spend.remaining(), 0.0);

    let local = server_with(ResponseTemplate::new(200).set_body_json(text_reply("local"))).await;
    let cloud = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&cloud).await;
    let store = MemoryStore::default();
    store.set(OPENROUTER_KEY, "k").unwrap();
    let c = ModelChooser::new(
        Arc::new(OpenAiCompatClient::local(url(&local), "m")),
        url(&cloud),
        "m".into(),
        Arc::new(store),
        spend,
    );
    let (_, used, notice) = c.chat_routed(Route::Cloud, &msgs(), &[]).await.unwrap();
    assert_eq!(used, Used::Local);
    assert!(notice.unwrap().contains("spending record"));
    // The bad file was not silently overwritten.
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ this is not json");
}

struct SleepyStore(Duration);

impl pikko_agent::secrets::SecretStore for SleepyStore {
    fn get(&self, _: &str) -> Option<String> {
        std::thread::sleep(self.0);
        Some("k".into())
    }
    fn set(&self, _: &str, _: &str) -> Result<(), pikko_agent::secrets::SecretError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_hanging_keyring_falls_back_to_local() {
    let local = server_with(ResponseTemplate::new(200).set_body_json(text_reply("local"))).await;
    let cloud = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&cloud).await;
    let c = ModelChooser::new(
        Arc::new(OpenAiCompatClient::local(url(&local), "m")),
        url(&cloud),
        "m".into(),
        Arc::new(SleepyStore(Duration::from_millis(800))),
        Arc::new(SpendTracker::new(5.0)),
    )
    .with_secret_timeout(Duration::from_millis(100));
    let started = std::time::Instant::now();
    let (_, used, notice) = c.chat_routed(Route::Cloud, &msgs(), &[]).await.unwrap();
    assert!(started.elapsed() < Duration::from_millis(600));
    assert_eq!(used, Used::Local);
    let notice = notice.unwrap();
    assert!(notice.contains("keyring") && notice.contains("add your OpenRouter key"), "{notice}");
}

#[tokio::test]
async fn a_failed_request_still_costs_a_conservative_estimate() {
    let s = server_with(ResponseTemplate::new(503)).await;
    let spend = Arc::new(SpendTracker::new(1.0));
    let c = OpenAiCompatClient::cloud(url(&s), "m", "k".into(), spend.clone());
    let long = "x".repeat(4000);
    assert!(c.chat(&[Msg::user(&long)], &[]).await.is_err());
    // 4000+ characters is about 1000+ tokens at 0.00001 per token.
    assert!(spend.remaining() < 0.99, "{}", spend.remaining());
}

#[tokio::test]
async fn a_request_that_never_connected_costs_nothing() {
    let spend = Arc::new(SpendTracker::new(1.0));
    let c = OpenAiCompatClient::cloud("http://127.0.0.1:1/v1".into(), "m", "k".into(), spend.clone());
    assert!(c.chat(&msgs(), &[]).await.is_err());
    assert!((spend.remaining() - 1.0).abs() < 1e-12);
}

#[tokio::test]
async fn concurrent_requests_cannot_overshoot_the_cap() {
    let reply = json!({"choices":[{"message":{"content":"ok"}}],"usage":{"cost":0.01}});
    let s = server_with(ResponseTemplate::new(200).set_body_json(reply).set_delay(Duration::from_millis(300))).await;
    let spend = Arc::new(SpendTracker::new(0.015));
    let c = Arc::new(OpenAiCompatClient::cloud(url(&s), "m", "k".into(), spend.clone()));
    let long = "x".repeat(4000); // about 0.01 estimated at the default price
    let msgs = vec![Msg::user(&long)];
    let (a, b) = tokio::join!(c.chat(&msgs, &[]), c.chat(&msgs, &[]));
    let ok = [a.is_ok(), b.is_ok()];
    assert_eq!(ok.iter().filter(|x| **x).count(), 1, "exactly one may run: {ok:?}");
    assert!(spend.remaining() >= 0.0);
    assert!((spend.remaining() - 0.005).abs() < 1e-9, "{}", spend.remaining());
}

#[tokio::test]
async fn rejections_that_are_never_billed_cost_nothing() {
    for status in [401u16, 403, 429] {
        let s = server_with(ResponseTemplate::new(status)).await;
        let spend = Arc::new(SpendTracker::new(1.0));
        let c = OpenAiCompatClient::cloud(url(&s), "m", "k".into(), spend.clone());
        let long = "x".repeat(4000);
        assert!(c.chat(&[Msg::user(&long)], &[]).await.is_err());
        assert!((spend.remaining() - 1.0).abs() < 1e-12, "{status}: {}", spend.remaining());
    }
}
