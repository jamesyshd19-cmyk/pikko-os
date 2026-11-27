//! Decides how a request is handled. Simple commands are matched with fixed
//! patterns and never reach a model.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::json;

use crate::tool::ToolCall;

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    Direct(ToolCall),
    Local,
    Cloud,
}

struct Patterns {
    adjust: Regex,
    adjust_turn_first: Regex,
    set: Regex,
    mute: Regex,
    cleanup: Regex,
    making: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        adjust: Regex::new(
            r"(?i)^(?:please\s+)?(?:turn\s+|make\s+|bring\s+)?(?:the\s+)?(brightness|volume)\s+(up|down)(?:\s+a\s+(?:bit|little))?(?:\s+please)?$",
        )
        .unwrap(),
        adjust_turn_first: Regex::new(
            r"(?i)^(?:please\s+)?turn\s+(up|down)\s+(?:the\s+)?(brightness|volume)(?:\s+a\s+(?:bit|little))?(?:\s+please)?$",
        )
        .unwrap(),
        set: Regex::new(
            r"(?i)^(?:please\s+)?(?:set|change|make)\s+(?:the\s+)?(brightness|volume)\s+(?:to|at)\s+(\d{1,3})\s*(?:%|percent)?$",
        )
        .unwrap(),
        mute: Regex::new(
            r"(?i)^(?:please\s+)?(un)?mute(?:\s+(?:the\s+)?(?:sound|volume|audio))?(?:\s+please)?$",
        )
        .unwrap(),
        cleanup: Regex::new(
            r"(?i)^(?:please\s+)?(?:free\s+up\s+(?:some\s+)?(?:disk\s+)?space|clean\s+up\s+(?:my\s+)?(?:computer|disk|files|storage))(?:\s+please)?$",
        )
        .unwrap(),
        making: Regex::new(
            r"(?i)\b(make|create|write|draft|build|generate)\b(?:\W+\w+){0,2}?\W+(slides?|presentation|deck|document|doc|letter|report|spreadsheet|sheet|table|app|tool|tracker|timetable|poster|email)\b",
        )
        .unwrap(),
    })
}

fn adjust_call(what: &str, dir: &str) -> ToolCall {
    let delta = if dir.eq_ignore_ascii_case("up") { 10 } else { -10 };
    let tool = if what.eq_ignore_ascii_case("brightness") {
        "display.adjust_brightness"
    } else {
        "audio.adjust_volume"
    };
    ToolCall { tool: tool.into(), args: json!({ "delta": delta }) }
}

pub fn route(text: &str, device_only: bool) -> Route {
    let p = patterns();
    let t = text.trim().trim_end_matches(['.', '!']).trim();

    if let Some(c) = p.adjust.captures(t) {
        return Route::Direct(adjust_call(&c[1], &c[2]));
    }
    if let Some(c) = p.adjust_turn_first.captures(t) {
        return Route::Direct(adjust_call(&c[2], &c[1]));
    }
    if let Some(c) = p.set.captures(t) {
        let percent: u32 = c[2].parse().unwrap_or(100);
        let percent = percent.min(100);
        let tool = if c[1].eq_ignore_ascii_case("brightness") {
            "display.set_brightness"
        } else {
            "audio.set_volume"
        };
        return Route::Direct(ToolCall { tool: tool.into(), args: json!({ "percent": percent }) });
    }
    if let Some(c) = p.mute.captures(t) {
        let on = c.get(1).is_none();
        return Route::Direct(ToolCall { tool: "audio.mute".into(), args: json!({ "on": on }) });
    }
    if p.cleanup.is_match(t) {
        return Route::Direct(ToolCall { tool: "storage.cleanup".into(), args: json!({}) });
    }
    if p.making.is_match(t) && !device_only {
        return Route::Cloud;
    }
    Route::Local
}
