//! `pikko updates`: Ubuntu toggles the apt drop-in, Mac a settings file.

use std::path::PathBuf;

use pikko_agent::platform::Platform;
use pikko_agent::text::strip_control;
use pikko_agent::updates::{self, AptState};

use crate::ago;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `on`: None shows the status. Returns the exit code.
pub fn run(on: Option<bool>) -> u8 {
    match Platform::current() {
        Platform::Linux => ubuntu(on),
        Platform::Mac => mac(on),
    }
}

fn apt_dir() -> PathBuf {
    // Tests point this elsewhere; release builds always use the real folder.
    if cfg!(debug_assertions)
        && let Some(d) = std::env::var_os("PIKKO_APT_CONF_DIR").filter(|d| !d.is_empty())
    {
        return PathBuf::from(d);
    }
    PathBuf::from(updates::APT_CONF_DIR)
}

fn ubuntu(on: Option<bool>) -> u8 {
    let dir = apt_dir();
    if let Some(on) = on {
        if let Err(e) = updates::apt_set(&dir, on) {
            eprintln!("{e}");
            return 1;
        }
        println!(
            "{}",
            if on {
                "Okay, automatic updates are on."
            } else {
                "Okay, automatic updates are off. Get updates with: sudo apt update && sudo apt upgrade"
            }
        );
        return 0;
    }
    let state = match updates::apt_state(&dir) {
        AptState::On => "on (installed by unattended-upgrades)",
        AptState::Off => "off (turn on with: sudo pikko updates on)",
        AptState::Missing => "not set up (Pikko wasn't installed from the Pikko apt package)",
    };
    println!("Automatic updates: {state}");
    println!("Version: {VERSION}");
    let stamp = std::fs::metadata("/var/lib/apt/periodic/unattended-upgrades-stamp").and_then(|m| m.modified());
    match stamp.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
        Some(t) => println!("Last automatic update run: {}", ago(t.as_secs())),
        None => println!("Last automatic update run: not yet"),
    }
    if !std::path::Path::new("/usr/bin/unattended-upgrade").exists() {
        println!("unattended-upgrades isn't installed, so nothing updates on its own. Install it with: sudo apt install unattended-upgrades");
    } else if let Some(period) = periodic_setting()
        && period != "1"
    {
        println!(
            "Ubuntu's daily automatic upgrades are not on (APT::Periodic::Unattended-Upgrade is \"{}\"). Turn them on with: sudo dpkg-reconfigure -plow unattended-upgrades",
            strip_control(&period, false)
        );
    }
    0
}

/// APT::Periodic::Unattended-Upgrade from `apt-config dump` ("0" when unset),
/// or None if apt-config can't be run.
fn periodic_setting() -> Option<String> {
    let out = std::process::Command::new("/usr/bin/apt-config").arg("dump").output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(updates::unattended_upgrade_period(&String::from_utf8_lossy(&out.stdout)).unwrap_or_else(|| "0".into()))
}

fn mac(on: Option<bool>) -> u8 {
    let Some(settings) = updates::settings_path() else {
        eprintln!("I couldn't find your home folder.");
        return 1;
    };
    if let Some(on) = on {
        if let Err(e) = updates::save_auto_updates(&settings, on) {
            eprintln!("I couldn't save that: {e}");
            return 1;
        }
        println!(
            "{}",
            if on {
                "Okay, automatic updates are on."
            } else {
                "Okay, automatic updates are off. Get updates with: brew upgrade pikko"
            }
        );
        return 0;
    }
    let state = if updates::load_auto_updates(&settings) { "on" } else { "off" };
    println!("Automatic updates: {state}");
    println!("Version: {VERSION}");
    match updates::status_path().and_then(|p| updates::load_status(&p)) {
        Some(s) => println!(
            "Last check: {}: {}",
            ago(s.checked_at_unix),
            strip_control(&s.outcome.words(), false)
        ),
        None => println!("Last check: not yet"),
    }
    0
}
