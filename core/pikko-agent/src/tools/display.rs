use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::int_arg;
use crate::tool::{ActionPlan, Outcome, Registry, Tool, ToolError};
use crate::undo::{CommandRunner, percent_from_brightness};

const ACTION: &str = "display.brightness";
/// The screen must never be able to go black.
const MIN_BRIGHTNESS: i64 = 5;

pub fn register(reg: &mut Registry, runner: Arc<dyn CommandRunner>) {
    reg.register(Box::new(SetBrightness { runner: runner.clone() }));
    reg.register(Box::new(AdjustBrightness { runner }));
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

async fn apply_percent(runner: &dyn CommandRunner, plan: &ActionPlan) -> Result<Outcome, ToolError> {
    let p = percent_of(plan)?;
    runner
        .run(&["brightnessctl", "set", &format!("{p}%")])
        .map_err(|e| ToolError::Failed(e.to_string()))?;
    Ok(Outcome::Done { message: plan.summary.clone() })
}

struct SetBrightness {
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
        apply_percent(self.runner.as_ref(), plan).await
    }
}

struct AdjustBrightness {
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
        let out = self
            .runner
            .run(&["brightnessctl", "-m"])
            .map_err(|_| ToolError::Failed("I couldn't read the current brightness.".into()))?;
        let current: i64 = percent_from_brightness(&out)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| ToolError::Failed("I couldn't read the current brightness.".into()))?;
        Ok(plan_for((current + delta.clamp(-100, 100)).clamp(MIN_BRIGHTNESS, 100)))
    }
    async fn apply(&self, plan: &ActionPlan, _args: &Value) -> Result<Outcome, ToolError> {
        apply_percent(self.runner.as_ref(), plan).await
    }
}
