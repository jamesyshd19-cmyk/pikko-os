//! Which on-screen actions are fine, which need a yes, and which stop for the user.

use regex::Regex;
use serde::Deserialize;

use super::action::{ComputerAction, Element, Point, Rect, Target};

/// Keys the assistant may press.
pub const ALLOWED_KEYS: &[&str] = &[
    "enter", "tab", "shift+tab", "escape", "up", "down", "left", "right", "space", "backspace",
    "delete", "cmd+c", "cmd+v", "cmd+a", "cmd+f", "cmd+t", "cmd+w", "cmd+z", "home", "end",
    "pageup", "pagedown",
];

const RISKY_WORDS: &str = "send|post|publish|buy|pay|order|delete|remove|erase|format|uninstall|confirm|submit|accept|agree|transfer";
const SECRET_NAMES: &str = r"password|passcode|\bpin\b|card number|cvv|cvc|one-time code|verification code";
const SIGN_IN_TITLES: &str = r"sign in|log in|two-factor|2fa|captcha|verify you are human";
const AUTH_WINDOW_OWNERS: &[&str] = &["securityagent", "coreautha", "usernotificationcenter"];

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Allow,
    AskFirst { preview: String },
    HandOver { reason: String },
    Reject { reason: String },
}

/// Apps and windows the assistant never sees and never targets.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct NeverShow {
    pub bundle_ids: Vec<String>,
    /// A window whose title contains any of these (any capitals) is hidden.
    pub title_words: Vec<String>,
}

impl Default for NeverShow {
    fn default() -> Self {
        Self {
            bundle_ids: [
                "com.1password.1password",
                "com.bitwarden.desktop",
                "org.keepassxc.keepassxc",
                "com.apple.keychainaccess",
                "com.apple.Passwords",
            ]
            .map(String::from)
            .to_vec(),
            title_words: vec!["Private".into(), "Incognito".into()],
        }
    }
}

impl NeverShow {
    /// Reads the editable file (`~/.config/pikko/never-show.toml`). Missing keys keep the defaults.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|_| "The never-show list isn't written correctly.".to_string())
    }

    pub fn hides(&self, e: &Element) -> bool {
        let title = e.window_title.to_lowercase();
        self.bundle_ids.iter().any(|b| b.eq_ignore_ascii_case(&e.app_bundle))
            || self.title_words.iter().any(|w| !w.is_empty() && title.contains(&w.to_lowercase()))
    }
}

fn word_regex(words: &str) -> Regex {
    Regex::new(&format!(r"(?i)\b(?:{words})\b")).expect("fixed pattern")
}

fn hard_stop(e: &Element) -> Option<String> {
    let owner = e.app_bundle.to_lowercase();
    let title = e.window_title.to_lowercase();
    let why = if e.role == "AXSecureTextField" || e.secure {
        "This is a password box."
    } else if AUTH_WINDOW_OWNERS.iter().any(|o| owner.contains(o)) && title.contains("authenticat") {
        "Your Mac is asking you to prove it's you."
    } else if Regex::new(&format!("(?i){SECRET_NAMES}")).expect("fixed pattern").is_match(&e.name) {
        "This asks for a secret code or card detail."
    } else if Regex::new(&format!("(?i){SIGN_IN_TITLES}")).expect("fixed pattern").is_match(&e.window_title) {
        "This page is asking you to sign in or prove you're human."
    } else {
        return None;
    };
    Some(format!("This needs you: {why}"))
}

fn on_screen(p: Point, screens: &[Rect]) -> bool {
    screens.iter().any(|s| s.contains(p))
}

fn reject(reason: &str) -> Verdict {
    Verdict::Reject { reason: reason.into() }
}

pub fn judge(
    action: &ComputerAction,
    target: Option<&Element>,
    focused: Option<&Element>,
    screens: &[Rect],
    never_show: &NeverShow,
) -> Verdict {
    // Points off every screen are refused, never moved onto one.
    let points: Vec<Point> = match action {
        ComputerAction::Click { target: Target::Point(p), .. } => vec![*p],
        ComputerAction::Drag { from, to } => vec![*from, *to],
        _ => vec![],
    };
    if points.iter().any(|p| !on_screen(*p, screens)) {
        return reject("That spot isn't on any screen.");
    }

    match action {
        ComputerAction::Press { combo } if !ALLOWED_KEYS.contains(&combo.as_str()) => {
            return reject("I can't press that key.");
        }
        ComputerAction::Click { target: Target::Element(_), .. } if target.is_none() => {
            return reject("I can't find that on screen.");
        }
        _ => {}
    }

    let acts = matches!(
        action,
        ComputerAction::Click { .. }
            | ComputerAction::Drag { .. }
            | ComputerAction::Scroll { .. }
            | ComputerAction::Type { .. }
            | ComputerAction::Press { .. }
    );
    if !acts {
        return Verdict::Allow;
    }
    let types = matches!(action, ComputerAction::Type { .. } | ComputerAction::Press { .. });
    let involved: Vec<&Element> = target.into_iter().chain(types.then_some(focused).flatten()).collect();

    if involved.iter().any(|e| never_show.hides(e)) {
        return reject("I'm not allowed to use that app or window.");
    }
    if let Some(reason) = involved.iter().find_map(|e| hard_stop(e)) {
        return Verdict::HandOver { reason };
    }
    if matches!(action, ComputerAction::Click { .. })
        && let Some(e) = target
        && word_regex(RISKY_WORDS).is_match(&e.name)
    {
        return Verdict::AskFirst { preview: format!("Click \"{}\"", e.name) };
    }
    Verdict::Allow
}
