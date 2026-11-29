use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{int_arg, run_argv, tool_error};
use crate::platform::Platform;
use crate::tool::{ActionPlan, Outcome, Registry, Tool, ToolError};
use crate::undo::CommandRunner;

const ACTION: &str = "display.brightness";
/// The screen must never be able to go black.
const MIN_BRIGHTNESS: i64 = 5;

pub fn register(reg: &mut Registry, platform: Platform, runner: Arc<dyn CommandRunner>) {
    reg.register(Box::new(SetBrightness { platform, runner: runner.clone() }));
    reg.register(Box::new(AdjustBrightness { platform, runner }));
}

fn plan_for(percent: i64) -> ActionPlan {
    ActionPlan {
        action: ACTION.into(),
        summary: format!("Set brightness to {percent}%"),
        details: vec![],
        needs_undo: false,
    }
}

fn percent_of(plan: &ActionPlan) -> Result<&str, ToolError> {
    plan.summary
        .rsplit(' ')
        .next()
        .map(|s| s.trim_end_matches('%'))
        .ok_or_else(|| ToolError::Failed("I lost track of the brightness".into()))
}

async fn apply_percent(
    platform: Platform,
    runner: &Arc<dyn CommandRunner>,
    plan: &ActionPlan,
) -> Result<Outcome, ToolError> {
    let p: u32 = percent_of(plan)?
        .parse()
        .map_err(|_| ToolError::Failed("I lost track of the brightness".into()))?;
    run_argv(runner, platform.brightness_set(p)).await.map_err(|e| tool_error(platform, e, None))?;
    Ok(Outcome::Done { message: plan.summary.clone() })
}

struct SetBrightness {
    platform: Platform,
    runner: Arc<dyn CommandRunner>,
}

#[async_trait]
impl Tool for SetBrightness {
    fn name(&self) -> &'static str { "display.set_brightness" }
    fn action(&self) -> &'static str { ACTION }
    fn description(&self) -> &'static str { "Set the screen brightness to a percentage." }
    fn schema(&self) -> Value {
        json!({"type":"object","properties":{"percent":{"type":"integer","minimum":0,"maximum":100}},"required":["percent"]})
    }
    async fn plan(&self, args: &Value) -> Result<ActionPlan, ToolError> {
        let p = int_arg(args, "percent", "how bright you want the screen")?;
        Ok(plan_for(p.clamp(MIN_BRIGHTNESS, 100)))
    }
    async fn apply(&self, plan: &ActionPlan, _args: &Value) -> Result<Outcome, ToolError> {
        apply_percent(self.platform, &self.runner, plan).await
    }
}

struct AdjustBrightness {
    platform: Platform,
    runner: Arc<dyn CommandRunner>,
}

#[async_trait]
impl Tool for AdjustBrightness {
    fn name(&self) -> &'static str { "display.adjust_brightness" }
    fn action(&self) -> &'static str { ACTION }
    fn description(&self) -> &'static str { "Make the screen brighter or dimmer by a number of percentage points." }
    fn schema(&self) -> Value {
        json!({"type":"object","properties":{"delta":{"type":"integer","minimum":-100,"maximum":100}},"required":["delta"]})
    }
    async fn plan(&self, args: &Value) -> Result<ActionPlan, ToolError> {
        let delta = int_arg(args, "delta", "how much brighter or dimmer you want the screen")?;
        let out = run_argv(&self.runner, self.platform.brightness_get())
            .await
            .map_err(|e| tool_error(self.platform, e, Some("I couldn't read the current brightness.")))?;
        let current: i64 = self
            .platform
            .parse_brightness(&out)
            .map(i64::from)
            .ok_or_else(|| ToolError::Failed("I couldn't read the current brightness.".into()))?;
        Ok(plan_for((current + delta.clamp(-100, 100)).clamp(MIN_BRIGHTNESS, 100)))
    }
    async fn apply(&self, plan: &ActionPlan, _args: &Value) -> Result<Outcome, ToolError> {
        apply_percent(self.platform, &self.runner, plan).await
    }
}
