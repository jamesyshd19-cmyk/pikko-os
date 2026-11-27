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
    ("apps.install", Tier::AsksFirst),
    ("apps.remove", Tier::AsksFirst),
    ("network.disconnect", Tier::AsksFirst),
    ("online.send", Tier::AsksFirst),
];

fn lookup<'a, T>(action: &str, find: impl Fn(&str) -> Option<&'a T>) -> Option<&'a T> {
    if let Some(v) = find(action) {
        return Some(v);
    }
    // Try "a.b.*" then "a.*" for "a.b.c".
    let mut end = action.len();
    while let Some(dot) = action[..end].rfind('.') {
        let pattern = format!("{}.*", &action[..dot]);
        if let Some(v) = find(&pattern) {
            return Some(v);
        }
        end = dot;
    }
    None
}

fn default_tier(action: &str) -> Option<Tier> {
    lookup(action, |k| DEFAULTS.iter().find(|(n, _)| *n == k).map(|(_, t)| t)).copied()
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
        if let Some(t) = lookup(action, |k| self.overrides.get(k)) {
            return *t;
        }
        default_tier(action).unwrap_or(Tier::AsksFirst)
    }

    pub fn set(&mut self, action: &str, tier: Tier) -> Result<(), PolicyError> {
        if tier == Tier::UserOnly || default_tier(action) == Some(Tier::UserOnly) {
            return Err(PolicyError::UserOnly(action.to_string()));
        }
        self.overrides.insert(action.to_string(), tier);
        Ok(())
    }

    pub fn from_toml(text: &str) -> Result<Policy, PolicyError> {
        let file: PolicyFile =
            toml::from_str(text).map_err(|e| PolicyError::Parse(e.to_string()))?;
        let mut policy = Policy::defaults();
        for (action, tier) in file.tiers {
            policy.set(&action, tier)?;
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
