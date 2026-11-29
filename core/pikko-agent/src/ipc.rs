//! Messages between the `pikko` client and the daemon: one JSON object per line.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::tier::Tier;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Ask { text: String },
    Approve { id: Uuid },
    Decline { id: Uuid },
    Undo,
    History,
    Tiers,
    SetTier { action: String, tier: Tier },
    /// The user confirms their settings after damage was found.
    ClearSafeMode,
    /// Ask to permanently empty the recoverable area (goes through approval).
    EmptyStaging,
    /// The "This device only" switch.
    SetDeviceOnly { on: bool },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryItem {
    pub at_unix: u64,
    pub summary: String,
    pub undoable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TierItem {
    pub action: String,
    pub tier: Tier,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Response {
    Done { message: String },
    NeedsApproval {
        id: Uuid,
        summary: String,
        details: Vec<String>,
        /// Other things asked for in the same request that haven't been run yet.
        #[serde(default)]
        not_run: Vec<String>,
    },
    Refused { message: String },
    History(Vec<HistoryItem>),
    Tiers(Vec<TierItem>),
    Error { message: String },
}

/// The default socket on this machine, if one can be worked out.
pub fn default_socket_path() -> Option<PathBuf> {
    crate::paths::default_socket().ok()
}
