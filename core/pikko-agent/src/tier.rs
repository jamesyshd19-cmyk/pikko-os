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
    safe_mode: bool,
    #[serde(default)]
    tiers: BTreeMap<String, Tier>,
}

#[derive(Debug, Clone)]
pub struct Policy {
    overrides: BTreeMap<String, Tier>,
    /// Set when the settings file was damaged and no good copy existed:
    /// nothing runs without asking until the user saves settings again.
    safe_mode: bool,
}

impl Policy {
    pub fn defaults() -> Policy {
        Policy { overrides: BTreeMap::new(), safe_mode: false }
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
        if tier == Tier::JustDoesIt && (self.safe_mode || must_ask(action)) { Tier::AsksFirst } else { tier }
    }

    pub fn set(&mut self, action: &str, tier: Tier) -> Result<(), PolicyError> {
        if tier == Tier::UserOnly || default_tier(action) == Some(Tier::UserOnly) {
            return Err(PolicyError::UserOnly(action.to_string()));
        }
        let tier = if tier == Tier::JustDoesIt && must_ask(action) { Tier::AsksFirst } else { tier };
        self.overrides.insert(action.to_string(), tier);
        Ok(())
    }

    /// True while settings are being held back after damage; only the user's
    /// confirmation (`clear_safe_mode`) ends it.
    pub fn is_safe_mode(&self) -> bool {
        self.safe_mode
    }

    pub fn clear_safe_mode(&mut self) {
        self.safe_mode = false;
    }

    /// Reads the user's file entry by entry. A bad entry is skipped (and
    /// mentioned on stderr) and never costs the user their other settings.
    pub fn from_toml(text: &str) -> Result<Policy, PolicyError> {
        let doc: toml::Table = text.parse().map_err(|e: toml::de::Error| PolicyError::Parse(e.to_string()))?;
        let mut policy = Policy::defaults();
        policy.safe_mode = doc.get("safe_mode").and_then(|v| v.as_bool()).unwrap_or(false);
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
        let file = PolicyFile { safe_mode: self.safe_mode, tiers: self.overrides.clone() };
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

/// Loads the user's permission settings. A file damaged by a crash or power cut
/// never silently re-enables actions the user turned off: the last saved copy is
/// used instead, and if there is none, everything asks first until settings are
/// saved again. The returned notice is plain words for the user.
pub fn load_policy(path: &std::path::Path) -> (Policy, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Policy::defaults(), None),
        // Anything else (unreadable bytes, permissions) is damage, not "no file".
        Err(_) => String::new(),
    };
    let readable = path.exists() && std::fs::read_to_string(path).is_ok();
    if readable && let Ok(p) = Policy::from_toml(&text) {
        return (p, None);
    }
    let _ = std::fs::rename(path, sibling(path, "broken"));
    if let Ok(p) = std::fs::read_to_string(sibling(path, "bak"))
        .map_err(|_| ())
        .and_then(|t| Policy::from_toml(&t).map_err(|_| ()))
    {
        // Put the good copy back as the real file, so the next start finds it.
        let _ = save_policy(path, &p);
        return (p, Some("Your permission settings were damaged, so I restored your last saved settings.".into()));
    }
    let mut p = Policy::defaults();
    p.safe_mode = true;
    // Remember it on disk, so a restart can't quietly forget it.
    let _ = save_policy(path, &p);
    (p, Some("Your permission settings were damaged and no saved copy exists, so I'll ask before every change until you set them again.".into()))
}

/// Saves settings atomically (write a temporary file, flush, rename) and keeps
/// the previous good file as a backup for [`load_policy`].
pub fn save_policy(path: &std::path::Path, policy: &Policy) -> std::io::Result<()> {
    save_policy_text(path, &policy.to_toml())
}

/// Same as [`save_policy`], for settings already rendered to TOML.
pub fn save_policy_text(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if let Ok(old) = std::fs::read_to_string(path)
        && Policy::from_toml(&old).is_ok()
    {
        std::fs::write(sibling(path, "bak"), old)?;
    }
    let tmp = sibling(path, "tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

fn sibling(path: &std::path::Path, ext: &str) -> std::path::PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(ext);
    path.with_file_name(name)
}
