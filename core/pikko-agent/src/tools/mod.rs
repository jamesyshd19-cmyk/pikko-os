//! The built-in tools.

pub mod audio;
pub mod display;
pub mod storage;

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use crate::platform::Platform;
use crate::tool::{Registry, ToolError};
use crate::undo::{CommandRunner, UndoError, run_command};

/// Reads a whole-number argument, or explains in plain words what is missing.
pub(crate) fn int_arg(args: &Value, key: &str, what: &str) -> Result<i64, ToolError> {
    args.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| ToolError::BadArgs(format!("I need to know {what}.")))
}

/// Runs a platform command line (see [`Platform`]).
pub(crate) async fn run_argv(
    runner: &Arc<dyn CommandRunner>,
    argv: Vec<String>,
) -> Result<String, UndoError> {
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_command(runner, &refs).await
}

/// A plain-words error. A missing helper gets its install hint; anything else
/// gets `fallback`, or the error's own text when `fallback` is `None`.
pub(crate) fn tool_error(platform: Platform, e: UndoError, fallback: Option<&str>) -> ToolError {
    if let UndoError::CommandMissing { prog, .. } = &e
        && let Some(hint) = platform.missing_tool_hint(prog)
    {
        return ToolError::Failed(hint.into());
    }
    ToolError::Failed(fallback.map(str::to_string).unwrap_or_else(|| e.to_string()))
}

/// All built-in tools. Storage cleanup is included when a home folder is known.
pub fn default_registry(runner: Arc<dyn CommandRunner>, staging: PathBuf) -> Registry {
    default_registry_for(Platform::current(), runner, staging)
}

pub fn default_registry_for(
    platform: Platform,
    runner: Arc<dyn CommandRunner>,
    staging: PathBuf,
) -> Registry {
    registry_for(platform, runner, staging, std::env::var_os("HOME").map(PathBuf::from))
}

pub fn registry_for_home(
    runner: Arc<dyn CommandRunner>,
    staging: PathBuf,
    home: Option<PathBuf>,
) -> Registry {
    registry_for(Platform::current(), runner, staging, home)
}

pub fn registry_for(
    platform: Platform,
    runner: Arc<dyn CommandRunner>,
    staging: PathBuf,
    home: Option<PathBuf>,
) -> Registry {
    let mut reg = Registry::new();
    display::register(&mut reg, platform, runner.clone());
    audio::register(&mut reg, platform, runner);
    reg.register(Box::new(storage::StorageEmptyStaging::new(staging.clone())));
    if let Some(home) = home {
        reg.register(Box::new(storage::StorageCleanup::new(home, staging).with_platform(platform)));
    }
    reg
}
