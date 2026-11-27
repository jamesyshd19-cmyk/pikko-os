//! Talking to a local or cloud model through an OpenAI-compatible API.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::guard::mask_secrets;
use crate::router::Route;
use crate::secrets::SecretStore;
use crate::tool::ToolCall;

pub const DEFAULT_CLOUD_URL: &str = "https://openrouter.ai/api/v1";
pub const DEFAULT_LOCAL_URL: &str = "http://127.0.0.1:11434/v1";
pub const OPENROUTER_KEY: &str = "openrouter-api-key";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Msg {
    pub role: String,
    pub content: String,
}

impl Msg {
    pub fn new(role: &str, content: &str) -> Msg {
        Msg { role: role.into(), content: content.into() }
    }
    pub fn system(content: &str) -> Msg {
        Msg::new("system", content)
    }
    pub fn user(content: &str) -> Msg {
        Msg::new("user", content)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Text(String),
    ToolCalls(Vec<ToolCall>),
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("I couldn't reach the model.")]
    Unreachable,
    #[error("The model turned me away (code {0}).")]
    Status(u16),
    #[error("The model's answer didn't make sense to me.")]
    BadReply,
    #[error("I couldn't reach the assistant on this device. Is it running?")]
    LocalUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Used {
    Local,
    Cloud,
}

#[async_trait]
pub trait ChatClient: Send + Sync {
    async fn chat(&self, messages: &[Msg], tools: &[Value]) -> Result<Reply, ModelError>;
}

// ------------------------------------------------------------ spending

/// Tracks cloud spend for the current calendar month (UTC).
pub struct SpendTracker {
    pub cap_usd_per_month: f64,
    state: Mutex<(i64, f64)>, // (month number, spent)
    file: Option<PathBuf>,
}

/// Months since year 0 for a point in time, using the civil calendar.
fn month_number(t: SystemTime) -> i64 {
    let days = t.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs() as i64 / 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    y * 12 + (m - 1)
}

impl SpendTracker {
    pub fn new(cap_usd_per_month: f64) -> Self {
        SpendTracker { cap_usd_per_month, state: Mutex::new((0, 0.0)), file: None }
    }

    pub fn unlimited() -> Self {
        Self::new(f64::INFINITY)
    }

    /// Keeps the month's total in a file so a restart doesn't reset the cap.
    pub fn with_file(cap_usd_per_month: f64, file: PathBuf) -> Self {
        let saved = std::fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str::<(i64, f64)>(&s).ok())
            .unwrap_or((0, 0.0));
        SpendTracker { cap_usd_per_month, state: Mutex::new(saved), file: Some(file) }
    }

    pub fn record(&self, usd: f64) {
        self.record_at(usd, SystemTime::now());
    }

    pub fn remaining(&self) -> f64 {
        self.remaining_at(SystemTime::now())
    }

    pub fn record_at(&self, usd: f64, now: SystemTime) {
        let month = month_number(now);
        let mut st = self.state.lock().unwrap();
        if st.0 != month {
            *st = (month, 0.0);
        }
        st.1 += usd.max(0.0);
        if let Some(f) = &self.file {
            if let Some(dir) = f.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(f, serde_json::to_string(&*st).unwrap_or_default());
        }
    }

    pub fn remaining_at(&self, now: SystemTime) -> f64 {
        let st = self.state.lock().unwrap();
        let spent = if st.0 == month_number(now) { st.1 } else { 0.0 };
        (self.cap_usd_per_month - spent).max(0.0)
    }
}

// -------------------------------------------------------------- client

pub struct OpenAiCompatClient {
    pub base_url: String,
    pub model: String,
    pub key: Option<String>,
    pub spend: Arc<SpendTracker>,
    /// Text sent to a cloud service is scanned and secrets are hidden.
    mask: bool,
    http: reqwest::Client,
}

impl OpenAiCompatClient {
    fn build(base_url: String, model: &str, key: Option<String>, spend: Arc<SpendTracker>, mask: bool) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .expect("http client");
        OpenAiCompatClient { base_url, model: model.into(), key, spend, mask, http }
    }

    /// A model running on this device. No key, no masking, no cost.
    pub fn local(base_url: String, model: &str) -> Self {
        Self::build(base_url, model, None, Arc::new(SpendTracker::unlimited()), false)
    }

    /// A cloud model. Secrets are masked before anything is sent.
    pub fn cloud(base_url: String, model: &str, key: String, spend: Arc<SpendTracker>) -> Self {
        Self::build(base_url, model, Some(key), spend, true)
    }
}

#[async_trait]
impl ChatClient for OpenAiCompatClient {
    async fn chat(&self, messages: &[Msg], tools: &[Value]) -> Result<Reply, ModelError> {
        let messages: Vec<Msg> = messages
            .iter()
            .map(|m| Msg {
                role: m.role.clone(),
                content: if self.mask { mask_secrets(&m.content) } else { m.content.clone() },
            })
            .collect();
        let mut body = json!({ "model": self.model, "messages": messages });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
        }
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let mut req = self.http.post(url).json(&body);
        if let Some(k) = &self.key {
            req = req.bearer_auth(k);
        }
        let resp = req.send().await.map_err(|_| ModelError::Unreachable)?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ModelError::Status(status.as_u16()));
        }
        let v: Value = resp.json().await.map_err(|_| ModelError::BadReply)?;
        let cost = v["usage"]["cost"].as_f64().unwrap_or(0.0);
        self.spend.record(cost);
        parse_reply(&v)
    }
}

fn parse_reply(v: &Value) -> Result<Reply, ModelError> {
    let msg = &v["choices"][0]["message"];
    if let Some(calls) = msg["tool_calls"].as_array().filter(|c| !c.is_empty()) {
        let mut out = Vec::new();
        for c in calls {
            let name = c["function"]["name"].as_str().ok_or(ModelError::BadReply)?;
            let args = match &c["function"]["arguments"] {
                Value::String(s) if s.trim().is_empty() => json!({}),
                Value::String(s) => serde_json::from_str(s).map_err(|_| ModelError::BadReply)?,
                Value::Null => json!({}),
                other => other.clone(),
            };
            out.push(ToolCall { tool: crate::tool::from_wire_name(name), args });
        }
        return Ok(Reply::ToolCalls(out));
    }
    match msg["content"].as_str() {
        Some(t) => Ok(Reply::Text(t.to_string())),
        None => Err(ModelError::BadReply),
    }
}

// ------------------------------------------------------------- chooser

pub struct ModelChooser {
    local: Arc<dyn ChatClient>,
    cloud_base_url: String,
    cloud_model: String,
    secrets: Arc<dyn SecretStore>,
    spend: Arc<SpendTracker>,
    device_only: AtomicBool,
}

impl ModelChooser {
    pub fn new(
        local: Arc<dyn ChatClient>,
        cloud_base_url: String,
        cloud_model: String,
        secrets: Arc<dyn SecretStore>,
        spend: Arc<SpendTracker>,
    ) -> Self {
        ModelChooser {
            local,
            cloud_base_url,
            cloud_model,
            secrets,
            spend,
            device_only: AtomicBool::new(false),
        }
    }

    /// The "This device only" switch.
    pub fn set_device_only(&self, on: bool) {
        self.device_only.store(on, Ordering::SeqCst);
    }

    async fn ask_local(&self, msgs: &[Msg], tools: &[Value]) -> Result<Reply, ModelError> {
        self.local.chat(msgs, tools).await.map_err(|_| ModelError::LocalUnavailable)
    }

    /// Runs the request where the route says, falling back to this device with
    /// a plain notice when the cloud can't be used.
    pub async fn chat_routed(
        &self,
        route: Route,
        msgs: &[Msg],
        tools: &[Value],
    ) -> Result<(Reply, Used, Option<String>), ModelError> {
        let local = |notice: Option<String>| async move {
            self.ask_local(msgs, tools).await.map(|r| (r, Used::Local, notice))
        };
        if route != Route::Cloud || self.device_only.load(Ordering::SeqCst) {
            return local(None).await;
        }

        let secrets = self.secrets.clone();
        let key = tokio::task::spawn_blocking(move || secrets.get(OPENROUTER_KEY))
            .await
            .ok()
            .flatten()
            .filter(|k| !k.trim().is_empty());
        let Some(key) = key else {
            return local(Some(
                "To use the cloud, add your OpenRouter key in Settings. I used this device instead.".into(),
            ))
            .await;
        };
        if self.spend.remaining() <= 0.0 {
            return local(Some(
                "You've reached your monthly limit for cloud AI, so I used this device instead.".into(),
            ))
            .await;
        }
        let client = OpenAiCompatClient::cloud(
            self.cloud_base_url.clone(),
            &self.cloud_model,
            key,
            self.spend.clone(),
        );
        match client.chat(msgs, tools).await {
            Ok(r) => Ok((r, Used::Cloud, None)),
            Err(ModelError::Status(401 | 403)) => {
                local(Some(
                    "The cloud didn't accept your OpenRouter key, so I used this device instead. You can check the key in Settings.".into(),
                ))
                .await
            }
            Err(_) => {
                local(Some(
                    "I couldn't reach the cloud, so I used this device instead.".into(),
                ))
                .await
            }
        }
    }
}
