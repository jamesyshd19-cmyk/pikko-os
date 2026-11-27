use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::int_arg;
use crate::tool::{ActionPlan, Outcome, Registry, Tool, ToolError};
use crate::undo::{CommandRunner, percent_from_volume};

const ACTION: &str = "audio.volume";
const SINK: &str = "@DEFAULT_AUDIO_SINK@";

pub fn register(reg: &mut Registry, runner: Arc<dyn CommandRunner>) {
    reg.register(Box::new(SetVolume { runner: runner.clone() }));
    reg.register(Box::new(AdjustVolume { runner: runner.clone() }));
    reg.register(Box::new(Mute { runner }));
}

fn plan_for(summary: String) -> ActionPlan {
    ActionPlan { action: ACTION.into(), summary, details: vec![], needs_undo: false }
}

fn volume_plan(percent: i64) -> ActionPlan {
    plan_for(format!("Set volume to {percent}%"))
}

async fn apply_percent(runner: &dyn CommandRunner, plan: &ActionPlan) -> Result<Outcome, ToolError> {
    let p: f64 = plan
        .summary
        .rsplit(' ')
        .next()
        .and_then(|s| s.trim_end_matches('%').parse().ok())
        .ok_or_else(|| ToolError::Failed("I lost track of the volume".into()))?;
    runner
        .run(&["wpctl", "set-volume", SINK, &format!("{:.2}", p / 100.0)])
        .map_err(|e| ToolError::Failed(e.to_string()))?;
    Ok(Outcome::Done { message: plan.summary.clone() })
}

struct SetVolume {
    runner: Arc<dyn CommandRunner>,
}

#[async_trait]
impl Tool for SetVolume {
    fn name(&self) -> &'static str { "audio.set_volume" }
    fn action(&self) -> &'static str { ACTION }
    fn description(&self) -> &'static str { "Set the sound volume to a percentage." }
    fn schema(&self) -> Value {
        json!({"type":"object","properties":{"percent":{"type":"integer","minimum":0,"maximum":100}},"required":["percent"]})
    }
    async fn plan(&self, args: &Value) -> Result<ActionPlan, ToolError> {
        let p = int_arg(args, "percent", "how loud you want the sound")?;
        Ok(volume_plan(p.clamp(0, 100)))
    }
    async fn apply(&self, plan: &ActionPlan, _args: &Value) -> Result<Outcome, ToolError> {
        apply_percent(self.runner.as_ref(), plan).await
    }
}

struct AdjustVolume {
    runner: Arc<dyn CommandRunner>,
}

#[async_trait]
impl Tool for AdjustVolume {
    fn name(&self) -> &'static str { "audio.adjust_volume" }
    fn action(&self) -> &'static str { ACTION }
    fn description(&self) -> &'static str { "Make the sound louder or quieter by a number of percentage points." }
    fn schema(&self) -> Value {
        json!({"type":"object","properties":{"delta":{"type":"integer","minimum":-100,"maximum":100}},"required":["delta"]})
    }
    async fn plan(&self, args: &Value) -> Result<ActionPlan, ToolError> {
        let delta = int_arg(args, "delta", "how much louder or quieter you want the sound")?;
        let out = self
            .runner
            .run(&["wpctl", "get-volume", SINK])
            .map_err(|_| ToolError::Failed("I couldn't read the current volume.".into()))?;
        let current: i64 = percent_from_volume(&out)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| ToolError::Failed("I couldn't read the current volume.".into()))?;
        Ok(volume_plan((current + delta.clamp(-100, 100)).clamp(0, 100)))
    }
    async fn apply(&self, plan: &ActionPlan, _args: &Value) -> Result<Outcome, ToolError> {
        apply_percent(self.runner.as_ref(), plan).await
    }
}

struct Mute {
    runner: Arc<dyn CommandRunner>,
}

#[async_trait]
impl Tool for Mute {
    fn name(&self) -> &'static str { "audio.mute" }
    fn action(&self) -> &'static str { ACTION }
    fn description(&self) -> &'static str { "Mute or unmute the sound." }
    fn schema(&self) -> Value {
        json!({"type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]})
    }
    async fn plan(&self, args: &Value) -> Result<ActionPlan, ToolError> {
        let on = args
            .get("on")
            .and_then(Value::as_bool)
            .ok_or_else(|| ToolError::BadArgs("I need to know whether to mute or unmute.".into()))?;
        Ok(plan_for(if on { "Mute the sound" } else { "Turn the sound back on" }.into()))
    }
    async fn apply(&self, plan: &ActionPlan, _args: &Value) -> Result<Outcome, ToolError> {
        let on = plan.summary == "Mute the sound";
        self.runner
            .run(&["wpctl", "set-mute", SINK, if on { "1" } else { "0" }])
            .map_err(|e| ToolError::Failed(e.to_string()))?;
        Ok(Outcome::Done { message: plan.summary.clone() })
    }
}
