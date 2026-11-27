//! Permission tiers and the policy that maps actions to them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    JustDoesIt,
    AsksFirst,
    Off,
    UserOnly,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PolicyError {
    #[error("That setting is always left to you, so it can't be changed: {0}")]
    UserOnly(String),
    #[error("I couldn't read the permissions file: {0}")]
    Parse(String),
}

/// Built-in defaults. Matching is by exact name, then the longest `prefix.*`.
const DEFAULTS: &[(&str, Tier)] = &[
    // User only: never done by the assistant.
    ("auth.*", Tier::UserOnly),
    ("payment.*", Tier::UserOnly),
    ("account.signin", Tier::UserOnly),
    ("disk.encryption", Tier::UserOnly),
    // Just does it.
    ("audio.*", Tier::JustDoesIt),
    ("display.*", Tier::JustDoesIt),
    ("network.wifi.*", Tier::JustDoesIt),
    ("bluetooth.*", Tier::JustDoesIt),
    ("text.size", Tier::JustDoesIt),
    ("printers.*", Tier::JustDoesIt),
    // Asks first.
    ("storage.delete", Tier::AsksFirst),
    ("storage.purge", Tier::AsksFirst),
    ("apps.install", Tier::AsksFirst),
    ("apps.remove", Tier::AsksFirst),
    ("network.disconnect", Tier::AsksFirst),
    ("online.send", Tier::AsksFirst),
];

/// Exact names beat any pattern; longer `prefix.*` patterns beat shorter ones.
fn specificity(pattern: &str) -> usize {
    if pattern.ends_with(".*") { pattern.matches('.').count() } else { 100 }
}

fn matches(pattern: &str, action: &str) -> bool {
    match pattern.strip_suffix(".*") {
        Some(prefix) => action.starts_with(prefix) && action[prefix.len()..].starts_with('.'),
        None => pattern == action,
    }
}

fn default_tier(action: &str) -> Option<Tier> {
    DEFAULTS
        .iter()
        .filter(|(p, _)| matches(p, action))
        .max_by_key(|(p, _)| specificity(p))
        .map(|(_, t)| *t)
}

/// Actions that change or remove things must never run without asking.
fn must_ask(action: &str) -> bool {
    ["storage.", "apps.", "online."].iter().any(|p| action.starts_with(p))
        || action == "network.disconnect"
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PolicyFile {
    #[serde(default)]
    tiers: BTreeMap<String, Tier>,
}

#[derive(Debug, Clone)]
pub struct Policy {
    overrides: BTreeMap<String, Tier>,
}

impl Policy {
    pub fn defaults() -> Policy {
        Policy { overrides: BTreeMap::new() }
    }

    pub fn tier_for(&self, action: &str) -> Tier {
        // User-only actions can never be moved, whatever the overrides say.
        if default_tier(action) == Some(Tier::UserOnly) {
            return Tier::UserOnly;
        }
        // The most specific entry wins; at equal specificity the user's choice wins.
        let from_defaults = DEFAULTS
            .iter()
            .filter(|(p, _)| matches(p, action))
            .map(|(p, t)| ((specificity(p), 0u8), *t));
        let from_user = self
            .overrides
            .iter()
            .filter(|(p, _)| matches(p, action))
            .map(|(p, t)| ((specificity(p), 1u8), *t));
        let tier = from_defaults
            .chain(from_user)
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, t)| t)
            .unwrap_or(Tier::AsksFirst);
        if tier == Tier::JustDoesIt && must_ask(action) { Tier::AsksFirst } else { tier }
    }

    pub fn set(&mut self, action: &str, tier: Tier) -> Result<(), PolicyError> {
        if tier == Tier::UserOnly || default_tier(action) == Some(Tier::UserOnly) {
            return Err(PolicyError::UserOnly(action.to_string()));
        }
        let tier = if tier == Tier::JustDoesIt && must_ask(action) { Tier::AsksFirst } else { tier };
        self.overrides.insert(action.to_string(), tier);
        Ok(())
    }

    /// Reads the user's file entry by entry. A bad entry is skipped (and
    /// mentioned on stderr) and never costs the user their other settings.
    pub fn from_toml(text: &str) -> Result<Policy, PolicyError> {
        let doc: toml::Table = text.parse().map_err(|e: toml::de::Error| PolicyError::Parse(e.to_string()))?;
        let mut policy = Policy::defaults();
        let Some(tiers) = doc.get("tiers").and_then(|t| t.as_table()) else {
            return Ok(policy);
        };
        for (action, value) in tiers {
            let tier = value
                .as_str()
                .and_then(|s| serde_json::from_value::<Tier>(serde_json::Value::String(s.to_string())).ok());
            match tier {
                Some(t) => {
                    if policy.set(action, t).is_err() {
                        eprintln!("Skipping the permission for {action}: it can't be changed.");
                    }
                }
                None => eprintln!("Skipping the permission for {action}: I don't understand it."),
            }
        }
        Ok(policy)
    }

    pub fn to_toml(&self) -> String {
        let file = PolicyFile { tiers: self.overrides.clone() };
        toml::to_string(&file).unwrap_or_default()
    }

    /// Every default action with its current tier, for showing in settings.
    pub fn listing(&self) -> Vec<(String, Tier)> {
        let mut names: Vec<String> = DEFAULTS.iter().map(|(n, _)| n.to_string()).collect();
        for k in self.overrides.keys() {
            if !names.contains(k) {
                names.push(k.clone());
            }
        }
        names.sort();
        names.into_iter().map(|n| { let t = self.tier_for(&n); (n, t) }).collect()
    }
}
