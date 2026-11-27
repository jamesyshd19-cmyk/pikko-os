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
/// Assumed price when a reply doesn't say what it cost: deliberately on the high side.
pub const DEFAULT_FALLBACK_USD_PER_TOKEN: f64 = 0.00001;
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
    #[error("You've reached your monthly limit for cloud AI.")]
    CapReached,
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
    corrupt: bool,
    /// Estimated cost of requests that are in flight.
    reserved: Mutex<f64>,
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
        SpendTracker { cap_usd_per_month, state: Mutex::new((0, 0.0)), file: None, corrupt: false, reserved: Mutex::new(0.0) }
    }

    pub fn unlimited() -> Self {
        Self::new(f64::INFINITY)
    }

    /// Keeps the month's total in a file so a restart doesn't reset the cap.
    pub fn with_file(cap_usd_per_month: f64, file: PathBuf) -> Self {
        let (saved, corrupt) = match std::fs::read_to_string(&file) {
            Ok(text) => match serde_json::from_str::<(i64, f64)>(&text) {
                Ok(v) => (v, false),
                Err(_) => ((0, 0.0), true),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ((0, 0.0), false),
            Err(_) => ((0, 0.0), true),
        };
        SpendTracker { cap_usd_per_month, state: Mutex::new(saved), file: Some(file), corrupt, reserved: Mutex::new(0.0) }
    }

    /// True when the saved spending record couldn't be read. The cloud stays
    /// paused (nothing remains) rather than quietly starting from zero.
    pub fn is_corrupt(&self) -> bool {
        self.corrupt
    }

    /// Holds back an estimated cost for a request that is about to be sent, so
    /// several at once can't go past the cap. `None` if there isn't room.
    pub fn reserve(self: &Arc<Self>, estimate_usd: f64) -> Option<Reservation> {
        let mut reserved = self.reserved.lock().unwrap();
        if self.remaining() - *reserved < estimate_usd {
            return None;
        }
        *reserved += estimate_usd;
        Some(Reservation { tracker: self.clone(), estimate: estimate_usd, settled: false })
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
        if let Some(f) = self.file.as_ref().filter(|_| !self.corrupt) {
            if let Some(dir) = f.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(f, serde_json::to_string(&*st).unwrap_or_default());
        }
    }

    pub fn remaining_at(&self, now: SystemTime) -> f64 {
        if self.corrupt {
            return 0.0;
        }
        let st = self.state.lock().unwrap();
        let spent = if st.0 == month_number(now) { st.1 } else { 0.0 };
        (self.cap_usd_per_month - spent).max(0.0)
    }
}

/// A held-back amount. Settle it with the real cost; if it is dropped without
/// settling (the request failed after it may have been billed) the estimate is
/// recorded instead.
pub struct Reservation {
    tracker: Arc<SpendTracker>,
    estimate: f64,
    settled: bool,
}

impl Reservation {
    pub fn settle(mut self, actual_usd: f64) {
        self.settled = true;
        self.release();
        self.tracker.record(actual_usd);
    }

    /// The request never reached the service, so nothing was billed.
    pub fn cancel(mut self) {
        self.settled = true;
        self.release();
    }

    fn release(&self) {
        let mut r = self.tracker.reserved.lock().unwrap();
        *r = (*r - self.estimate).max(0.0);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.settled {
            self.release();
            self.tracker.record(self.estimate);
        }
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
    fallback_usd_per_token: f64,
    http: reqwest::Client,
}

impl OpenAiCompatClient {
    fn build(base_url: String, model: &str, key: Option<String>, spend: Arc<SpendTracker>, mask: bool) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .expect("http client");
        OpenAiCompatClient {
            base_url,
            model: model.into(),
            key,
            spend,
            mask,
            fallback_usd_per_token: DEFAULT_FALLBACK_USD_PER_TOKEN,
            http,
        }
    }

    /// A model running on this device. No key, no masking, no cost.
    pub fn local(base_url: String, model: &str) -> Self {
        Self::build(base_url, model, None, Arc::new(SpendTracker::unlimited()), false)
    }

    /// Price per token to assume when a reply doesn't include its cost.
    pub fn with_fallback_price(mut self, usd_per_token: f64) -> Self {
        self.fallback_usd_per_token = usd_per_token;
        self
    }

    /// What a cloud reply cost: the reported cost, else a cautious estimate.
    fn cost_of(&self, reply: &Value, request_chars: usize) -> f64 {
        let usage = &reply["usage"];
        let reported = usage["cost"].as_f64().unwrap_or(0.0);
        if !self.mask || reported > 0.0 {
            return reported.max(0.0);
        }
        let mut tokens = usage["total_tokens"].as_u64().unwrap_or(0);
        if tokens == 0 {
            tokens = usage["prompt_tokens"].as_u64().unwrap_or(0)
                + usage["completion_tokens"].as_u64().unwrap_or(0);
        }
        if tokens == 0 {
            // No usage at all: roughly four characters per token, both ways.
            let reply_chars = reply.to_string().len();
            tokens = (((request_chars + reply_chars) / 4) as u64).max(1);
        }
        tokens as f64 * self.fallback_usd_per_token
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
        if self.mask {
            // OpenRouter: include the cost of the request in the reply.
            body["usage"] = json!({ "include": true });
        }
        let request_chars = body.to_string().len();
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let mut req = self.http.post(url).json(&body);
        if let Some(k) = &self.key {
            req = req.bearer_auth(k);
        }
        // Cloud requests hold back an estimate first, and pay the estimate if
        // they fail after the service may already have billed for them.
        let reservation = if self.mask {
            let estimate = (request_chars / 4).max(1) as f64 * self.fallback_usd_per_token;
            Some(self.spend.reserve(estimate).ok_or(ModelError::CapReached)?)
        } else {
            None
        };
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                if e.is_connect()
                    && let Some(r) = reservation
                {
                    r.cancel(); // never reached the service
                }
                return Err(ModelError::Unreachable);
            }
        };
        let status = resp.status();
        if !status.is_success() {
            // Turned away before any work was done: nothing was billed.
            if matches!(status.as_u16(), 401 | 403 | 429)
                && let Some(r) = reservation
            {
                r.cancel();
            }
            return Err(ModelError::Status(status.as_u16()));
        }
        let v: Value = resp.json().await.map_err(|_| ModelError::BadReply)?;
        let cost = self.cost_of(&v, request_chars);
        match reservation {
            Some(r) => r.settle(cost),
            None => self.spend.record(cost),
        }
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
    fallback_usd_per_token: f64,
    secret_timeout: Duration,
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
            fallback_usd_per_token: DEFAULT_FALLBACK_USD_PER_TOKEN,
            secret_timeout: Duration::from_secs(5),
        }
    }

    /// How long to wait for the keyring before giving up.
    pub fn with_secret_timeout(mut self, timeout: Duration) -> Self {
        self.secret_timeout = timeout;
        self
    }

    pub fn with_fallback_price(mut self, usd_per_token: f64) -> Self {
        self.fallback_usd_per_token = usd_per_token;
        self
    }

    /// The "This device only" switch.
    pub fn set_device_only(&self, on: bool) {
        self.device_only.store(on, Ordering::SeqCst);
    }

    pub fn is_device_only(&self) -> bool {
        self.device_only.load(Ordering::SeqCst)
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
        let lookup = tokio::task::spawn_blocking(move || secrets.get(OPENROUTER_KEY));
        let key = match tokio::time::timeout(self.secret_timeout, lookup).await {
            Ok(joined) => joined.ok().flatten().filter(|k| !k.trim().is_empty()),
            Err(_) => {
                return local(Some(
                    "I couldn't get your OpenRouter key because the keyring is locked or not answering. Unlock it, or add your OpenRouter key in Settings again. I used this device instead.".into(),
                ))
                .await;
            }
        };
        let Some(key) = key else {
            return local(Some(
                "To use the cloud, add your OpenRouter key in Settings. I used this device instead.".into(),
            ))
            .await;
        };
        if self.spend.is_corrupt() {
            return local(Some(
                "I couldn't read your cloud spending record, so I've paused cloud AI to be safe and used this device instead."
                    .into(),
            ))
            .await;
        }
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
        )
        .with_fallback_price(self.fallback_usd_per_token);
        match client.chat(msgs, tools).await {
            Ok(r) => Ok((r, Used::Cloud, None)),
            Err(ModelError::Status(401 | 403)) => {
                local(Some(
                    "The cloud didn't accept your OpenRouter key, so I used this device instead. You can check the key in Settings.".into(),
                ))
                .await
            }
            Err(ModelError::CapReached) => {
                local(Some(
                    "You've reached your monthly limit for cloud AI, so I used this device instead.".into(),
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
