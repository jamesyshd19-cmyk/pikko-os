//! Making risky changes undoable: btrfs snapshots where available, otherwise
//! smaller-scope undo (staged files, remembered settings).

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::tool::ActionPlan;

#[derive(Debug, thiserror::Error)]
pub enum UndoError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Unavailable(String),
}

impl From<io::Error> for UndoError {
    fn from(e: io::Error) -> Self {
        UndoError::Failed(format!("A file operation didn't work ({e})"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: String,
    pub label: String,
    pub created: SystemTime,
    pub kind: SnapshotKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SnapshotKind {
    System,
    /// Pairs of (original path, staged path).
    Files { staged: Vec<(PathBuf, PathBuf)> },
    Setting { key: String, previous: String },
}

/// Runs an external program with a fixed argv. Never goes through a shell.
pub trait CommandRunner: Send + Sync {
    fn run(&self, argv: &[&str]) -> Result<String, UndoError>;
}

/// Runs real programs. The argv is passed straight to the OS.
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, argv: &[&str]) -> Result<String, UndoError> {
        let (prog, args) = argv
            .split_first()
            .ok_or_else(|| UndoError::Failed("No command given".into()))?;
        let out = std::process::Command::new(prog)
            .args(args)
            .output()
            .map_err(|e| UndoError::Failed(format!("I couldn't start {prog} ({e})")))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            Err(UndoError::Failed(format!("{prog} didn't finish properly")))
        }
    }
}

/// Records every argv it is given and returns a fixed answer. For tests.
#[derive(Clone, Default)]
pub struct FakeRunner {
    output: String,
    calls: Arc<Mutex<Vec<Vec<String>>>>,
    fail: Arc<Mutex<bool>>,
}

impl FakeRunner {
    pub fn new(output: &str) -> Self {
        FakeRunner { output: output.to_string(), ..Default::default() }
    }
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
    pub fn set_fail(&self, fail: bool) {
        *self.fail.lock().unwrap() = fail;
    }
}

impl CommandRunner for FakeRunner {
    fn run(&self, argv: &[&str]) -> Result<String, UndoError> {
        self.calls.lock().unwrap().push(argv.iter().map(|s| s.to_string()).collect());
        if *self.fail.lock().unwrap() {
            return Err(UndoError::Failed("The command failed".into()));
        }
        Ok(self.output.clone())
    }
}

#[async_trait]
pub trait UndoStore: Send + Sync {
    fn can_undo(&self, action: &str) -> bool;
    async fn before(&self, plan: &ActionPlan) -> Result<Snapshot, UndoError>;
    async fn restore(&self, snap: &Snapshot) -> Result<(), UndoError>;
}

// ---------------------------------------------------------------- btrfs

pub struct BtrfsSnapper {
    pub runner: Box<dyn CommandRunner>,
}

#[async_trait]
impl UndoStore for BtrfsSnapper {
    fn can_undo(&self, _action: &str) -> bool {
        true
    }

    async fn before(&self, plan: &ActionPlan) -> Result<Snapshot, UndoError> {
        let label = format!("Before: {}", plan.summary);
        let out = self
            .runner
            .run(&["snapper", "create", "--print-number", "--description", &label])?;
        let id = out.trim().to_string();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err(UndoError::Failed("I couldn't save a restore point first".into()));
        }
        Ok(Snapshot { id, label, created: SystemTime::now(), kind: SnapshotKind::System })
    }

    async fn restore(&self, snap: &Snapshot) -> Result<(), UndoError> {
        let range = format!("{}..0", snap.id);
        self.runner.run(&["snapper", "undochange", &range])?;
        Ok(())
    }
}

// ------------------------------------------------------------- fallback

/// Smaller-scope undo for systems without btrfs.
pub struct FallbackUndo {
    pub staging_dir: PathBuf,
    runner: Option<Arc<dyn CommandRunner>>,
}

impl FallbackUndo {
    pub fn new(staging_dir: PathBuf) -> Self {
        FallbackUndo { staging_dir, runner: None }
    }

    /// Lets the store read and put back display and sound settings.
    pub fn with_runner(mut self, runner: Arc<dyn CommandRunner>) -> Self {
        self.runner = Some(runner);
        self
    }

    fn runner(&self) -> Result<&Arc<dyn CommandRunner>, UndoError> {
        self.runner
            .as_ref()
            .ok_or_else(|| UndoError::Unavailable("I can't read the current setting".into()))
    }
}

pub(crate) fn percent_from_brightness(out: &str) -> Option<String> {
    // `brightnessctl -m` prints: device,class,current,percent%,max
    let field = out.lines().next()?.split(',').nth(3)?;
    let digits = field.trim().trim_end_matches('%');
    digits.parse::<u32>().ok().map(|n| n.to_string())
}

pub(crate) fn percent_from_volume(out: &str) -> Option<String> {
    // `wpctl get-volume` prints: Volume: 0.35 [MUTED]
    let v: f64 = out.split_whitespace().nth(1)?.parse().ok()?;
    Some(((v * 100.0).round() as u32).to_string())
}

#[async_trait]
impl UndoStore for FallbackUndo {
    fn can_undo(&self, action: &str) -> bool {
        action == "storage.delete"
            || action.starts_with("display.")
            || action.starts_with("audio.")
    }

    async fn before(&self, plan: &ActionPlan) -> Result<Snapshot, UndoError> {
        let label = format!("Before: {}", plan.summary);
        let id = Uuid::new_v4().simple().to_string();
        let kind = match plan.action.as_str() {
            "storage.delete" => {
                let dir = self.staging_dir.join(&id);
                let mut staged = Vec::new();
                for (n, p) in plan.details.iter().enumerate() {
                    let from = PathBuf::from(p);
                    check_path(&from)?;
                    let to = dir.join(n.to_string());
                    move_path(&from, &to)?;
                    staged.push((from, to));
                    // Keep the manifest current so a crash can be recovered by hand.
                    write_manifest(&dir, &staged)?;
                }
                SnapshotKind::Files { staged }
            }
            a if a.starts_with("display.") => {
                let out = self.runner()?.run(&["brightnessctl", "-m"])?;
                let previous = percent_from_brightness(&out).ok_or_else(|| {
                    UndoError::Unavailable("I can't read the current brightness".into())
                })?;
                SnapshotKind::Setting { key: plan.action.clone(), previous }
            }
            a if a.starts_with("audio.") => {
                let out = self
                    .runner()?
                    .run(&["wpctl", "get-volume", "@DEFAULT_AUDIO_SINK@"])?;
                let previous = percent_from_volume(&out).ok_or_else(|| {
                    UndoError::Unavailable("I can't read the current volume".into())
                })?;
                SnapshotKind::Setting { key: plan.action.clone(), previous }
            }
            _ => {
                return Err(UndoError::Unavailable(
                    "This can't be undone on this computer".into(),
                ));
            }
        };
        Ok(Snapshot { id, label, created: SystemTime::now(), kind })
    }

    async fn restore(&self, snap: &Snapshot) -> Result<(), UndoError> {
        match &snap.kind {
            SnapshotKind::Files { staged } => {
                for (orig, staged_path) in staged.iter().rev() {
                    if orig.exists() || orig.symlink_metadata().is_ok() {
                        return Err(UndoError::Failed(format!(
                            "Something new is already at {}, so I left your old copy in the safe folder",
                            orig.display()
                        )));
                    }
                    move_path(staged_path, orig)?;
                }
                Ok(())
            }
            SnapshotKind::Setting { key, previous } => {
                let runner = self.runner()?;
                if key.starts_with("display.") {
                    runner.run(&["brightnessctl", "set", &format!("{previous}%")])?;
                } else if key.starts_with("audio.") {
                    let v: f64 = previous.parse::<f64>().unwrap_or(0.0) / 100.0;
                    runner.run(&["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", &format!("{v:.2}")])?;
                }
                Ok(())
            }
            SnapshotKind::System => Err(UndoError::Unavailable(
                "That restore point belongs to the system snapshots".into(),
            )),
        }
    }
}

fn check_path(p: &Path) -> Result<(), UndoError> {
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(UndoError::Failed("I won't touch a file path that looks unsafe".into()));
    }
    Ok(())
}

fn write_manifest(dir: &Path, staged: &[(PathBuf, PathBuf)]) -> Result<(), UndoError> {
    fs::create_dir_all(dir)?;
    let json = serde_json::to_vec_pretty(staged)
        .map_err(|e| UndoError::Failed(format!("I couldn't write the restore list ({e})")))?;
    fs::write(dir.join("manifest.json"), json)?;
    Ok(())
}

/// Moves a file or folder. Uses rename; if the two places are on different
/// disks it copies first and only removes the original once the copy is done.
pub fn move_path(from: &Path, to: &Path) -> Result<(), UndoError> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_tree(from, to)?;
            let meta = fs::symlink_metadata(from)?;
            if meta.is_dir() {
                fs::remove_dir_all(from)?;
            } else {
                fs::remove_file(from)?;
            }
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
    } else if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

// ------------------------------------------------------------ detection

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
}

/// Picks btrfs snapshots when the root filesystem is btrfs and snapper exists.
pub fn detect_undo_store(staging: PathBuf) -> Box<dyn UndoStore> {
    let is_btrfs = SystemRunner
        .run(&["findmnt", "-no", "FSTYPE", "/"])
        .map(|s| s.trim() == "btrfs")
        .unwrap_or(false);
    if is_btrfs && on_path("snapper") {
        Box::new(BtrfsSnapper { runner: Box::new(SystemRunner) })
    } else {
        Box::new(FallbackUndo::new(staging).with_runner(Arc::new(SystemRunner)))
    }
}
