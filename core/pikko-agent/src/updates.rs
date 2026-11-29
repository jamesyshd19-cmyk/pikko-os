//! Automatic updates.
//!
//! Ubuntu: unattended-upgrades installs Pikko updates because the package
//! ships an apt drop-in that adds Pikko's origin. `pikko updates off` renames
//! that drop-in aside (see [`apt_set`]).
//!
//! Mac: agentd asks GitHub for the latest release now and then and, when it is
//! newer, runs `brew upgrade pikkoos/tap/pikko`. The daemon then restarts
//! itself when idle (see [`crate::selfrestart`]).

use std::cmp::Ordering;
use std::ffi::OsString;
use std::fmt;
use std::io::Read;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/pikkoos/pikko-os/releases/latest";
pub const FIRST_CHECK_AFTER: Duration = Duration::from_secs(10 * 60);
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
pub const BREW_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const BREW_PLACES: [&str; 2] = ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"];
const FORMULA: &str = "pikkoos/tap/pikko";

// ------------------------------------------------------------ versions

/// A release version: major.minor.patch with an optional pre-release part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Version {
    /// Reads `1.2.3`, `v1.2.3`, `1.2.3-rc.1` and `1.2.3+build` (build ignored).
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.strip_prefix('v').unwrap_or(s);
        let s = s.split('+').next().unwrap_or(s);
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (s, None),
        };
        let mut parts = core.split('.');
        let mut num = || -> Option<u64> {
            let p = parts.next()?;
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        };
        let (major, minor, patch) = (num()?, num()?, num()?);
        if parts.next().is_some() {
            return None;
        }
        Some(Version { major, minor, patch, pre })
    }

    /// The version of this build.
    pub fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is a version")
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(p) = &self.pre {
            write!(f, "-{p}")?;
        }
        Ok(())
    }
}

// ------------------------------------------------------------ timing

/// `base` stretched or shrunk by up to 20%: `unit` 0 gives 0.8x, 0.5 gives
/// 1x, 1 gives 1.2x. Out-of-range draws are clamped; NaN counts as 0.5.
pub fn jittered(base: Duration, unit: f64) -> Duration {
    let u = if unit.is_nan() { 0.5 } else { unit.clamp(0.0, 1.0) };
    base.mul_f64(0.8 + 0.4 * u)
}

/// A random number in [0, 1), from the system's random source.
pub fn random_unit() -> f64 {
    let bits = (uuid::Uuid::new_v4().as_u128() >> 75) as u64; // 53 random bits
    bits as f64 / (1u64 << 53) as f64
}

// ------------------------------------------------------------ decisions

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    UpToDate,
    Upgrade(Version),
}

/// Compares the running version with the latest release tag.
pub fn decide(current: &Version, latest_tag: &str) -> Result<Decision, String> {
    let latest = Version::parse(latest_tag)
        .ok_or_else(|| format!("the latest release has an unexpected name ({latest_tag})"))?;
    Ok(if latest > *current { Decision::Upgrade(latest) } else { Decision::UpToDate })
}

// ------------------------------------------------------------ settings

type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

fn non_empty(env: Env, name: &str) -> Option<PathBuf> {
    env(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `$XDG_CONFIG_HOME/pikko/updates.toml`, else `~/.config/pikko/updates.toml`
/// (beside policy.toml, on both platforms).
pub fn settings_path_from(env: Env) -> Option<PathBuf> {
    let base = non_empty(env, "XDG_CONFIG_HOME").or_else(|| non_empty(env, "HOME").map(|h| h.join(".config")))?;
    Some(base.join("pikko").join("updates.toml"))
}

/// `~/Library/Caches/pikko/update-status.json` (the Mac updater's record).
pub fn status_path_from(env: Env) -> Option<PathBuf> {
    Some(non_empty(env, "HOME")?.join("Library/Caches/pikko/update-status.json"))
}

pub fn settings_path() -> Option<PathBuf> {
    settings_path_from(&|k| std::env::var_os(k))
}

pub fn status_path() -> Option<PathBuf> {
    status_path_from(&|k| std::env::var_os(k))
}

#[derive(Deserialize)]
struct Settings {
    auto_updates: Option<bool>,
}

/// Automatic updates are on unless the settings file clearly says
/// `auto_updates = false`. A missing or unreadable file keeps the default
/// (on), because updates carry security fixes.
pub fn load_auto_updates(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return true };
    match toml::from_str::<Settings>(&text) {
        Ok(s) => s.auto_updates.unwrap_or(true),
        Err(_) => {
            eprintln!("The update settings file was unclear, so automatic updates stay on.");
            true
        }
    }
}

/// Saves the switch atomically; the file is 0600 and a folder this creates is 0700.
pub fn save_auto_updates(path: &Path, on: bool) -> std::io::Result<()> {
    write_private(path, format!("auto_updates = {on}\n").as_bytes())
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        create_private_dirs(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// Creates missing folders as 0700; existing folders are left as they are.
fn create_private_dirs(dir: &Path) -> std::io::Result<()> {
    if dir.exists() {
        return Ok(());
    }
    if let Some(parent) = dir.parent().filter(|d| !d.as_os_str().is_empty()) {
        create_private_dirs(parent)?;
    }
    match std::fs::create_dir(dir) {
        Ok(()) => std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

// ------------------------------------------------------------ status file

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckOutcome {
    UpToDate,
    Upgraded { to: String },
    UpgradeFailed { to: String, message: String },
    CheckFailed { message: String },
    NoBrew,
}

impl CheckOutcome {
    pub fn words(&self) -> String {
        match self {
            CheckOutcome::UpToDate => "up to date".into(),
            CheckOutcome::Upgraded { to } => format!("updated to {to}; Pikko restarts when idle"),
            CheckOutcome::UpgradeFailed { to, message } => format!("couldn't update to {to}: {message}"),
            CheckOutcome::CheckFailed { message } => format!("couldn't check for updates: {message}"),
            CheckOutcome::NoBrew => "a newer version exists, but Homebrew wasn't found".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStatus {
    pub checked_at_unix: u64,
    pub current: String,
    #[serde(default)]
    pub latest: Option<String>,
    pub outcome: CheckOutcome,
}

pub fn save_status(path: &Path, status: &UpdateStatus) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(status).map_err(std::io::Error::other)?;
    write_private(path, &json)
}

pub fn load_status(path: &Path) -> Option<UpdateStatus> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

// ------------------------------------------------------------ GitHub

#[async_trait]
pub trait ReleaseSource: Send + Sync {
    /// The tag of the latest published release, like `v0.2.1`.
    async fn latest_tag(&self) -> Result<String, String>;
}

/// Asks GitHub's public API. No cookies, no tokens, no identifiers: only a
/// User-Agent naming the program and its version, which GitHub requires.
pub struct GithubLatest {
    client: reqwest::Client,
    url: String,
}

impl GithubLatest {
    pub fn new(url: impl Into<String>, version: &str) -> Result<Self, String> {
        Self::with_timeout(url, version, HTTP_TIMEOUT)
    }

    pub fn with_timeout(url: impl Into<String>, version: &str, timeout: Duration) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .user_agent(format!("pikko-agentd/{version}"))
            .timeout(timeout)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(GithubLatest { client, url: url.into() })
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

#[async_trait]
impl ReleaseSource for GithubLatest {
    async fn latest_tag(&self) -> Result<String, String> {
        let resp = self
            .client
            .get(&self.url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| format!("no answer from GitHub ({e})"))?;
        if !resp.status().is_success() {
            return Err(format!("GitHub answered {}", resp.status()));
        }
        let release: Release = resp.json().await.map_err(|_| "GitHub's answer wasn't readable".to_string())?;
        Ok(release.tag_name)
    }
}

// ------------------------------------------------------------ running brew

/// A program to run with a fixed argv: no shell is involved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub set_env: Vec<(String, String)>,
    pub remove_env: Vec<String>,
    pub timeout: Duration,
}

pub trait Runner: Send + Sync {
    fn run(&self, inv: &Invocation) -> Result<(), String>;
}

/// Brew in one of the two standard places, never from PATH.
pub fn find_brew(exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    BREW_PLACES.iter().map(PathBuf::from).find(|p| exists(p))
}

pub fn brew_upgrade(brew: PathBuf) -> Invocation {
    Invocation {
        program: brew,
        args: vec!["upgrade".into(), FORMULA.into()],
        set_env: vec![("NONINTERACTIVE".into(), "1".into())],
        // Let brew tidy the old version away as it normally does.
        remove_env: vec!["HOMEBREW_NO_INSTALL_CLEANUP".into()],
        timeout: BREW_TIMEOUT,
    }
}

/// Runs a program, waits up to its timeout, and kills it if it takes longer.
pub struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(&self, inv: &Invocation) -> Result<(), String> {
        use std::process::{Command, Stdio};
        let mut cmd = Command::new(&inv.program);
        cmd.args(&inv.args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        for k in &inv.remove_env {
            cmd.env_remove(k);
        }
        for (k, v) in &inv.set_env {
            cmd.env(k, v);
        }
        let name = inv.program.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut child = cmd.spawn().map_err(|e| format!("couldn't start {name}: {e}"))?;
        // Read errors on a thread so a chatty program can't fill the pipe and stall.
        let stderr = child.stderr.take();
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stderr {
                let _ = s.read_to_end(&mut buf);
            }
            buf
        });
        let end = Instant::now() + inv.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() >= end => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(format!("lost track of {name}: {e}")),
            }
        };
        let err = reader.join().unwrap_or_default();
        match status {
            None => Err(format!("{name} took too long and was stopped")),
            Some(s) if s.success() => Ok(()),
            Some(s) => {
                let text = String::from_utf8_lossy(&err);
                let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
                let last: String = crate::text::strip_control(last, false).chars().take(300).collect();
                Err(if last.is_empty() { format!("{name} failed ({s})") } else { format!("{name} failed: {last}") })
            }
        }
    }
}

// ------------------------------------------------------------ one check

/// The Mac updater. Every field is injectable so tests use fakes.
pub struct Updater {
    pub current: Version,
    pub settings: PathBuf,
    pub status: PathBuf,
    pub source: Arc<dyn ReleaseSource>,
    pub runner: Arc<dyn Runner>,
    pub brew: Option<PathBuf>,
    /// True while brew runs, so the daemon doesn't restart under it.
    pub upgrading: Arc<AtomicBool>,
}

impl Updater {
    /// One check. Returns `None` (and touches nothing, not even the network)
    /// when automatic updates are off; otherwise the recorded status.
    pub async fn check_once(&self) -> Option<UpdateStatus> {
        if !load_auto_updates(&self.settings) {
            return None;
        }
        let mut status = UpdateStatus {
            checked_at_unix: now_unix(),
            current: self.current.to_string(),
            latest: None,
            outcome: CheckOutcome::UpToDate,
        };
        status.outcome = match self.source.latest_tag().await.and_then(|t| decide(&self.current, &t)) {
            Err(message) => CheckOutcome::CheckFailed { message },
            Ok(Decision::UpToDate) => {
                status.latest = Some(self.current.to_string());
                CheckOutcome::UpToDate
            }
            Ok(Decision::Upgrade(latest)) => {
                let to = latest.to_string();
                status.latest = Some(to.clone());
                match &self.brew {
                    None => CheckOutcome::NoBrew,
                    Some(brew) => match self.upgrade(brew.clone()).await {
                        Ok(()) => CheckOutcome::Upgraded { to },
                        Err(message) => CheckOutcome::UpgradeFailed { to, message },
                    },
                }
            }
        };
        if let Err(e) = save_status(&self.status, &status) {
            eprintln!("I couldn't save the update status: {e}");
        }
        Some(status)
    }

    async fn upgrade(&self, brew: PathBuf) -> Result<(), String> {
        self.upgrading.store(true, SeqCst);
        let runner = self.runner.clone();
        let inv = brew_upgrade(brew);
        let result = tokio::task::spawn_blocking(move || runner.run(&inv))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        self.upgrading.store(false, SeqCst);
        result
    }

    /// Checks shortly after start and then about every six hours, forever.
    pub async fn run_forever(self) {
        tokio::time::sleep(jittered(FIRST_CHECK_AFTER, random_unit())).await;
        loop {
            match self.check_once().await {
                Some(s) => eprintln!("Update check: {}", s.outcome.words()),
                None => eprintln!("Update check skipped: automatic updates are off."),
            }
            tokio::time::sleep(jittered(CHECK_EVERY, random_unit())).await;
        }
    }
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ------------------------------------------------------------ Ubuntu drop-in

pub const APT_CONF_DIR: &str = "/etc/apt/apt.conf.d";
pub const APT_DROPIN: &str = "52pikko-auto-updates";
/// apt ignores names ending in `.disabled` (Dir::Ignore-Files-Silently).
pub const APT_DROPIN_DISABLED: &str = "52pikko-auto-updates.disabled";
pub const APT_DROPIN_CONTENT: &str = include_str!("../../packaging/apt/52pikko-auto-updates");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AptState {
    On,
    Off,
    /// Neither file: Pikko wasn't installed from the package.
    Missing,
}

#[derive(Debug, thiserror::Error)]
pub enum AptError {
    #[error("Changing this needs administrator rights. Run: sudo pikko updates {0}")]
    NeedsRoot(&'static str),
    #[error("I couldn't change the update setting: {0}")]
    Io(std::io::Error),
}

pub fn apt_state(dir: &Path) -> AptState {
    if dir.join(APT_DROPIN).exists() {
        AptState::On
    } else if dir.join(APT_DROPIN_DISABLED).exists() {
        AptState::Off
    } else {
        AptState::Missing
    }
}

/// Off renames the drop-in to `.disabled`; on renames it back (or writes the
/// standard one if neither exists). dpkg treats a conffile the admin removed
/// as a local choice and doesn't bring it back on upgrade, so "off" survives
/// package upgrades; purge removes both names.
pub fn apt_set(dir: &Path, on: bool) -> Result<(), AptError> {
    let (main, disabled) = (dir.join(APT_DROPIN), dir.join(APT_DROPIN_DISABLED));
    let word = if on { "on" } else { "off" };
    let map = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::PermissionDenied { AptError::NeedsRoot(word) } else { AptError::Io(e) }
    };
    if on {
        if main.exists() {
            if disabled.exists() {
                std::fs::remove_file(&disabled).map_err(map)?;
            }
        } else if disabled.exists() {
            std::fs::rename(&disabled, &main).map_err(map)?;
        } else {
            let tmp = dir.join(format!("{APT_DROPIN}.tmp"));
            std::fs::write(&tmp, APT_DROPIN_CONTENT).map_err(map)?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).map_err(map)?;
            std::fs::rename(&tmp, &main).map_err(map)?;
        }
    } else if main.exists() {
        std::fs::rename(&main, &disabled).map_err(map)?;
    }
    Ok(())
}
