//! The built-in tools.

pub mod audio;
pub mod display;
pub mod storage;

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use crate::tool::{Registry, ToolError};
use crate::undo::CommandRunner;

/// Reads a whole-number argument, or explains in plain words what is missing.
pub(crate) fn int_arg(args: &Value, key: &str, what: &str) -> Result<i64, ToolError> {
    args.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| ToolError::BadArgs(format!("I need to know {what}.")))
}

/// All built-in tools. Storage cleanup is included when a home folder is known.
pub fn default_registry(runner: Arc<dyn CommandRunner>, staging: PathBuf) -> Registry {
    registry_for_home(runner, staging, std::env::var_os("HOME").map(PathBuf::from))
}

pub fn registry_for_home(
    runner: Arc<dyn CommandRunner>,
    staging: PathBuf,
    home: Option<PathBuf>,
) -> Registry {
    let mut reg = Registry::new();
    display::register(&mut reg, runner.clone());
    audio::register(&mut reg, runner);
    reg.register(Box::new(storage::StorageEmptyStaging::new(staging.clone())));
    if let Some(home) = home {
        reg.register(Box::new(storage::StorageCleanup::new(home, staging)));
    }
    reg
}
