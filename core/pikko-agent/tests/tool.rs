use async_trait::async_trait;
use pikko_agent::tool::*;
use serde_json::{Value, json};

struct FakeTool;

#[async_trait]
impl Tool for FakeTool {
    fn name(&self) -> &'static str { "test.echo" }
    fn action(&self) -> &'static str { "test.echo" }
    fn schema(&self) -> Value { json!({"type":"object","properties":{}}) }
    async fn plan(&self, _: &Value) -> Result<ActionPlan, ToolError> {
        Ok(ActionPlan { action: "test.echo".into(), summary: "Echo".into(), details: vec![], needs_undo: false })
    }
    async fn apply(&self, _: &ActionPlan, _: &Value) -> Result<Outcome, ToolError> {
        Ok(Outcome::Done { message: "ok".into() })
    }
}

fn registry() -> Registry {
    let mut r = Registry::new();
    r.register(Box::new(FakeTool));
    r
}

#[test]
fn registry_returns_registered_tool() {
    assert!(registry().get("test.echo").is_some());
}

#[test]
fn unknown_tool_is_none() {
    assert!(registry().get("rm").is_none());
}

#[test]
fn schemas_are_openai_function_format() {
    let s = registry().schemas();
    assert_eq!(s[0]["type"], "function");
    assert_eq!(s[0]["function"]["name"], "test__echo");
}

#[test]
fn wire_names_fit_openai_function_name_rules() {
    // OpenAI-compatible APIs (OpenRouter included) accept only ^[a-zA-Z0-9_-]{1,64}$.
    let re = regex::Regex::new(r"^[a-zA-Z0-9_-]{1,64}$").unwrap();
    for s in registry().schemas() {
        let n = s["function"]["name"].as_str().unwrap();
        assert!(re.is_match(n), "bad wire name {n}");
    }
    assert_eq!(pikko_agent::tool::wire_name("display.set_brightness"), "display__set_brightness");
    assert_eq!(pikko_agent::tool::from_wire_name("display__set_brightness"), "display.set_brightness");
}
