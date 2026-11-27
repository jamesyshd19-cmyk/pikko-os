//! The fixed registry of typed tools the assistant may use.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub tool: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionPlan {
    pub action: String,
    /// Plain words, shown to the user.
    pub summary: String,
    pub details: Vec<String>,
    pub needs_undo: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Outcome {
    Done { message: String },
    Refused { message: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("{0}")]
    BadArgs(String),
    #[error("{0}")]
    Failed(String),
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    /// The permission action this tool falls under, such as `display.brightness`.
    fn action(&self) -> &'static str;
    /// JSON schema of the arguments (the `parameters` object).
    fn schema(&self) -> Value;
    /// True if the tool returns text from outside (web pages, files, email).
    /// Everything proposed after it in the same request needs the user's OK.
    fn reads_untrusted(&self) -> bool {
        false
    }
    /// True for the rare action that can't be taken back. It always asks first,
    /// takes no snapshot, and must say so plainly in its summary.
    fn irreversible(&self) -> bool {
        false
    }
    /// One plain sentence describing the tool to the model.
    fn description(&self) -> &'static str {
        ""
    }
    async fn plan(&self, args: &Value) -> Result<ActionPlan, ToolError>;
    async fn apply(&self, plan: &ActionPlan, args: &Value) -> Result<Outcome, ToolError>;
}

#[derive(Default)]
pub struct Registry {
    tools: Vec<Box<dyn Tool>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, tool: Box<dyn Tool>) {
        assert!(!tool.name().contains("__"), "tool names must not contain \"__\": {}", tool.name());
        self.tools.push(tool);
    }

    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools.iter().find(|t| t.name() == name).map(|t| t.as_ref())
    }

    /// Tool definitions in OpenAI tool-call format.
    pub fn schemas(&self) -> Vec<Value> {
        self.tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": wire_name(t.name()),
                        "description": t.description(),
                        "parameters": t.schema(),
                    }
                })
            })
            .collect()
    }
}

/// Tool name as sent to the model. OpenAI-compatible APIs (OpenRouter included)
/// only accept `^[a-zA-Z0-9_-]{1,64}$`, so the dots in our names become `__`.
pub fn wire_name(name: &str) -> String {
    name.replace('.', "__")
}

/// Inverse of [`wire_name`]: the name a model sends back, mapped to our tool name.
pub fn from_wire_name(name: &str) -> String {
    name.replace("__", ".")
}
