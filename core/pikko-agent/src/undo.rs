//! Making risky changes undoable: btrfs snapshots where available, otherwise
//! smaller-scope undo (staged files, remembered settings).

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::platform::Platform;
use crate::tool::ActionPlan;

#[derive(Debug, thiserror::Error)]
pub enum UndoError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Unavailable(String),
    /// A helper program isn't installed. `detail` is the text shown as usual.
    #[error("{detail}")]
    CommandMissing { prog: String, detail: String },
    /// This restore point can never be used (files gone, or a conflict the user
    /// must sort out), so it is skipped from now on.
    #[error("{0}")]
    Unrecoverable(String),
    /// Something was changed and could not be fully put back.
    #[error("{0}")]
    PartiallyChanged(String),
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
        use std::io::Read;
        use std::process::{Command, Stdio};
        let (prog, args) = argv
            .split_first()
            .ok_or_else(|| UndoError::Failed("No command given".into()))?;
        let mut child = Command::new(prog)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                let detail = format!("I couldn't start {prog} ({e})");
                if e.kind() == std::io::ErrorKind::NotFound {
                    UndoError::CommandMissing { prog: prog.to_string(), detail }
                } else {
                    UndoError::Failed(detail)
                }
            })?;
        // Read output on its own thread so a chatty program can't fill the pipe.
        let mut stdout = child.stdout.take().expect("piped");
        let reader = std::thread::spawn(move || {
            let mut out = String::new();
            let _ = stdout.read_to_string(&mut out);
            out
        });
        let deadline = std::time::Instant::now() + COMMAND_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) if std::time::Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(UndoError::Failed(format!("{prog} took too long, so I stopped it")));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(UndoError::Failed(format!("I lost track of {prog} ({e})"))),
            }
        };
        let out = reader.join().unwrap_or_default();
        if status.success() {
            Ok(out.trim().to_string())
        } else {
            Err(UndoError::Failed(format!("{prog} didn't finish properly")))
        }
    }
}

/// How long an external command may run before it is stopped.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs a command off the async threads, with a time limit.
pub async fn run_command(runner: &Arc<dyn CommandRunner>, argv: &[&str]) -> Result<String, UndoError> {
    run_command_with(runner, argv, COMMAND_TIMEOUT).await
}

pub async fn run_command_with(
    runner: &Arc<dyn CommandRunner>,
    argv: &[&str],
    timeout: Duration,
) -> Result<String, UndoError> {
    let runner = runner.clone();
    let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    let job = tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        runner.run(&refs)
    });
    match tokio::time::timeout(timeout, job).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(UndoError::Failed("The command was interrupted".into())),
        Err(_) => Err(UndoError::Failed("That took too long, so I stopped waiting".into())),
    }
}

/// Records every argv it is given and returns a fixed answer. For tests.
#[derive(Clone, Default)]
pub struct FakeRunner {
    output: String,
    calls: Arc<Mutex<Vec<Vec<String>>>>,
    fail: Arc<Mutex<bool>>,
    missing: Option<String>,
    delay: Duration,
}

impl FakeRunner {
    pub fn new(output: &str) -> Self {
        FakeRunner { output: output.to_string(), ..Default::default() }
    }
    /// Pretends this program isn't installed.
    pub fn with_missing(mut self, prog: &str) -> Self {
        self.missing = Some(prog.to_string());
        self
    }

    /// Makes every command take this long, like a stuck program.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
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
        std::thread::sleep(self.delay);
        if let Some(prog) = &self.missing
            && argv.first() == Some(&prog.as_str())
        {
            return Err(UndoError::CommandMissing {
                prog: prog.clone(),
                detail: format!("I couldn't start {prog} (No such file or directory (os error 2))"),
            });
        }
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
    pub runner: Arc<dyn CommandRunner>,
}

#[async_trait]
impl UndoStore for BtrfsSnapper {
    fn can_undo(&self, _action: &str) -> bool {
        true
    }

    async fn before(&self, plan: &ActionPlan) -> Result<Snapshot, UndoError> {
        let label = format!("Before: {}", plan.summary);
        let out = run_command(
            &self.runner,
            &["snapper", "create", "--print-number", "--description", &label],
        )
        .await?;
        let id = out.trim().to_string();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err(UndoError::Failed("I couldn't save a restore point first".into()));
        }
        Ok(Snapshot { id, label, created: SystemTime::now(), kind: SnapshotKind::System })
    }

    async fn restore(&self, snap: &Snapshot) -> Result<(), UndoError> {
        if !matches!(snap.kind, SnapshotKind::System) {
            return Err(UndoError::Unavailable(
                "That restore point isn't a system snapshot, so I can't use it here".into(),
            ));
        }
        let range = format!("{}..0", snap.id);
        run_command(&self.runner, &["snapper", "undochange", &range]).await?;
        Ok(())
    }
}

// ------------------------------------------------------------- fallback

/// Smaller-scope undo for systems without btrfs.
/// Works out the allowed folders at the moment they are needed.
pub type RootsFn = Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

pub struct FallbackUndo {
    pub staging_dir: PathBuf,
    runner: Option<Arc<dyn CommandRunner>>,
    file_roots: Option<RootsFn>,
    platform: Platform,
}

impl FallbackUndo {
    pub fn new(staging_dir: PathBuf) -> Self {
        FallbackUndo { staging_dir, runner: None, file_roots: None, platform: Platform::current() }
    }

    /// Lets the store read and put back display and sound settings.
    pub fn with_runner(mut self, runner: Arc<dyn CommandRunner>) -> Self {
        self.runner = Some(runner);
        self
    }

    /// Which system's commands to use for settings (defaults to this one).
    pub fn with_platform(mut self, platform: Platform) -> Self {
        self.platform = platform;
        self
    }

    /// Limits file staging to these (canonical) folders. Anything else is refused.
    pub fn with_file_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.file_roots = Some(Arc::new(move || roots.clone()));
        self
    }

    /// Like `with_file_roots`, but the folders are looked up on every call, so
    /// folders created later are included and removed ones are not.
    pub fn with_file_roots_fn(mut self, roots: RootsFn) -> Self {
        self.file_roots = Some(roots);
        self
    }

    /// Turns "helper not installed" into the plain hint for this platform.
    fn explain_missing(&self, e: UndoError) -> UndoError {
        match &e {
            UndoError::CommandMissing { prog, .. } => match self.platform.missing_tool_hint(prog) {
                Some(hint) => UndoError::Unavailable(hint.into()),
                None => e,
            },
            _ => e,
        }
    }

    fn runner(&self) -> Result<&Arc<dyn CommandRunner>, UndoError> {
        self.runner
            .as_ref()
            .ok_or_else(|| UndoError::Unavailable("I can't read the current setting".into()))
    }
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
                let paths = plan.details.clone();
                let roots = self.file_roots.as_ref().map(|f| f());
                let summary = plan.summary.clone();
                let staged = tokio::task::spawn_blocking(move || stage_files(dir, paths, roots, &summary))
                    .await
                    .map_err(|_| UndoError::Failed("The file work was interrupted".into()))??;
                SnapshotKind::Files { staged }
            }
            a if a.starts_with("display.") => {
                let argv = self.platform.brightness_get();
                let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
                let out = run_command(self.runner()?, &refs)
                    .await
                    .map_err(|e| self.explain_missing(e))?;
                let previous = self.platform.parse_brightness(&out).ok_or_else(|| {
                    UndoError::Unavailable("I can't read the current brightness".into())
                })?;
                SnapshotKind::Setting { key: plan.action.clone(), previous: previous.to_string() }
            }
            a if a.starts_with("audio.") => {
                let argv = self.platform.volume_get();
                let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
                let out = run_command(self.runner()?, &refs).await?;
                let (percent, muted) = self.platform.parse_volume(&out).ok_or_else(|| {
                    UndoError::Unavailable("I can't read the current volume".into())
                })?;
                // Remember the mute switch too, so Undo really unmutes.
                let previous = if muted { format!("{percent} muted") } else { percent.to_string() };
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
                let staged = staged.clone();
                let dir = self.staging_dir.join(&snap.id);
                tokio::task::spawn_blocking(move || {
                    restore_files(&staged)?;
                    mark_restored(&dir);
                    Ok(())
                })
                    .await
                    .map_err(|_| UndoError::Failed("The file work was interrupted".into()))?
            }
            SnapshotKind::Setting { key, previous } => {
                let runner = self.runner()?;
                let run = |argv: Vec<String>| async move {
                    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
                    run_command(runner, &refs).await
                };
                if key.starts_with("display.") {
                    let percent: u32 = previous.parse().unwrap_or(0);
                    run(self.platform.brightness_set(percent))
                        .await
                        .map_err(|e| self.explain_missing(e))?;
                } else if key.starts_with("audio.") {
                    let muted = previous.ends_with(" muted");
                    let percent: u32 = previous.trim_end_matches(" muted").parse().unwrap_or(0);
                    run(self.platform.volume_set(percent)).await?;
                    run(self.platform.mute_set(muted)).await?;
                }
                Ok(())
            }
            SnapshotKind::System => Err(UndoError::Unavailable(
                "That restore point belongs to the system snapshots".into(),
            )),
        }
    }
}

/// `Ok(true)`: a regular file or folder to stage. `Ok(false)`: something
/// special (pipe, socket, device) that is left alone. `Err`: not allowed.
fn check_path(p: &Path, roots: Option<&[PathBuf]>) -> Result<bool, UndoError> {
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(UndoError::Failed("I won't touch a file path that looks unsafe".into()));
    }
    let meta = fs::symlink_metadata(p)
        .map_err(|_| UndoError::Failed(format!("I couldn't find {}", p.display())))?;
    if meta.file_type().is_symlink() {
        return Err(UndoError::Failed(format!("I won't move the link {}", p.display())));
    }
    if let Some(roots) = roots {
        // The path must be its own canonical form, so no folder on the way is a link.
        let canonical = p.canonicalize()?;
        let inside = roots.iter().any(|r| canonical.starts_with(r) && canonical != *r);
        if canonical != p || !inside {
            return Err(UndoError::Failed(format!(
                "I won't touch {} because it's outside the folders I clean",
                p.display()
            )));
        }
    }
    Ok(meta.is_file() || meta.is_dir())
}

fn stage_files(
    dir: PathBuf,
    paths: Vec<String>,
    roots: Option<Vec<PathBuf>>,
    summary: &str,
) -> Result<Vec<(PathBuf, PathBuf)>, UndoError> {
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (n, raw) in paths.iter().enumerate() {
        let from = PathBuf::from(raw);
        let step = check_path(&from, roots.as_deref()).and_then(|regular| {
            if !regular {
                return Ok(None);
            }
            let to = dir.join(n.to_string());
            move_path(&from, &to)?;
            Ok(Some((from.clone(), to)))
        });
        match step {
            Ok(Some(pair)) => {
                staged.push(pair);
                // Keep the manifest current so a crash can be recovered by hand.
                write_manifest(&dir, &Manifest::new(summary, &staged))?;
            }
            Ok(None) => {}
            Err(cause) => return Err(roll_back(&dir, staged, cause)),
        }
    }
    Ok(staged)
}

/// Puts already-staged items back after a failure, and says truthfully how it went.
fn roll_back(dir: &Path, staged: Vec<(PathBuf, PathBuf)>, cause: UndoError) -> UndoError {
    let mut stuck = Vec::new();
    for (orig, st) in staged.iter().rev() {
        if move_path(st, orig).is_err() {
            stuck.push(orig.display().to_string());
        }
    }
    let cause = cause.to_string();
    let cause = cause.trim_end_matches('.');
    if stuck.is_empty() {
        UndoError::Failed(format!("{cause}, so nothing was changed"))
    } else {
        UndoError::PartiallyChanged(format!(
            "{cause}. I also couldn't put these back where they were, but they're safe in {}: {}",
            dir.display(),
            stuck.join(", ")
        ))
    }
}

/// Puts staged items back. Safe to run again after a failure: items that are
/// already back are skipped.
fn restore_files(staged: &[(PathBuf, PathBuf)]) -> Result<(), UndoError> {
    // (what happened, can it ever work?)
    let mut failed: Vec<(String, bool)> = Vec::new();
    for (orig, st) in staged {
        let orig_there = orig.symlink_metadata().is_ok();
        let st_there = st.symlink_metadata().is_ok();
        match (orig_there, st_there) {
            (true, false) => {}
            (true, true) => {
                if !same_tree(orig, st) {
                    failed.push((
                        format!(
                            "{} (something new is already there, so I left your old copy in the safe folder)",
                            orig.display()
                        ),
                        true,
                    ));
                }
            }
            (false, true) => {
                if let Err(e) = move_path(st, orig) {
                    failed.push((format!("{} ({e})", orig.display()), false));
                }
            }
            (false, false) => {
                failed.push((format!("{} (it's no longer in the safe folder)", orig.display()), true));
            }
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    let terminal = failed.iter().all(|(_, t)| *t);
    let text = format!(
        "I couldn't put back {} of {} items: {}.",
        failed.len(),
        staged.len(),
        failed.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>().join("; ")
    );
    if terminal {
        Err(UndoError::Unrecoverable(format!("{text} I'll skip this one from now on.")))
    } else {
        Err(UndoError::Failed(format!("{text} The rest are back, and you can try again.")))
    }
}

/// True when none of a file snapshot's staged items exist any more.
pub fn files_gone(snap: &Snapshot) -> bool {
    match &snap.kind {
        SnapshotKind::Files { staged } => {
            !staged.is_empty() && staged.iter().all(|(_, st)| st.symlink_metadata().is_err())
        }
        _ => false,
    }
}

/// What is written next to staged files so Undo survives a restart.
#[derive(Serialize, Deserialize)]
struct Manifest {
    summary: String,
    created_unix: u64,
    staged: Vec<(PathBuf, PathBuf)>,
    #[serde(default)]
    restored: bool,
}

impl Manifest {
    fn new(summary: &str, staged: &[(PathBuf, PathBuf)]) -> Self {
        let created_unix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Manifest { summary: summary.to_string(), created_unix, staged: staged.to_vec(), restored: false }
    }
}

fn mark_restored(dir: &Path) {
    let file = dir.join("manifest.json");
    if let Ok(text) = fs::read_to_string(&file)
        && let Ok(mut m) = serde_json::from_str::<Manifest>(&text)
    {
        m.restored = true;
        if let Ok(json) = serde_json::to_vec_pretty(&m) {
            let _ = crate::text::write_atomic(&file, &json);
        }
    }
}

/// Rebuilds the undo history for staged files from the manifests on disk,
/// oldest first: (what it was, when, the restore point). Every manifest that
/// can't be used is mentioned on stderr.
pub fn load_file_snapshots(staging: &Path) -> Vec<(String, SystemTime, Snapshot)> {
    let (found, skipped) = load_file_snapshots_reporting(staging);
    for reason in skipped {
        eprintln!("Skipping a saved undo entry: {reason}");
    }
    found
}

/// Like [`load_file_snapshots`], but returns the reasons instead of printing them.
pub fn load_file_snapshots_reporting(
    staging: &Path,
) -> (Vec<(String, SystemTime, Snapshot)>, Vec<String>) {
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    let Ok(rd) = fs::read_dir(staging) else { return (out, skipped) };
    for entry in rd.flatten() {
        let dir = entry.path();
        let Some(id) = dir.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
        if id == "cleanup" || !dir.is_dir() {
            continue;
        }
        let text = match fs::read_to_string(dir.join("manifest.json")) {
            Ok(t) => t,
            Err(e) => {
                skipped.push(format!("{id}: no readable manifest ({e})"));
                continue;
            }
        };
        let m = match serde_json::from_str::<Manifest>(&text) {
            Ok(m) => m,
            Err(e) => {
                skipped.push(format!("{id}: the manifest is unreadable ({e})"));
                continue;
            }
        };
        if m.restored {
            continue;
        }
        let created = SystemTime::UNIX_EPOCH + Duration::from_secs(m.created_unix);
        let snap = Snapshot {
            id: id.clone(),
            label: format!("Before: {}", m.summary),
            created,
            kind: SnapshotKind::Files { staged: m.staged },
        };
        if files_gone(&snap) {
            skipped.push(format!("{id}: its files are no longer in the safe folder"));
            continue;
        }
        out.push((m.summary, created, snap));
    }
    out.sort_by_key(|(_, at, _)| *at);
    (out, skipped)
}

/// Compares two files in chunks, so a huge file is never held in memory.
fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    use std::io::Read;
    let mut fa = fs::File::open(a)?;
    let mut fb = fs::File::open(b)?;
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let na = read_full(&mut fa, &mut ba)?;
        let nb = read_full(&mut fb, &mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }

    fn read_full(f: &mut fs::File, buf: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            let n = f.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        Ok(filled)
    }
}

fn same_tree(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else { return false };
    if ma.is_file() && mb.is_file() {
        return ma.len() == mb.len() && same_bytes(a, b).unwrap_or(false);
    }
    if ma.is_dir() && mb.is_dir() {
        let names = |p: &Path| -> Option<Vec<std::ffi::OsString>> {
            let mut v: Vec<_> = fs::read_dir(p).ok()?.flatten().map(|e| e.file_name()).collect();
            v.sort();
            Some(v)
        };
        let (Some(na), Some(nb)) = (names(a), names(b)) else { return false };
        return na == nb && na.iter().all(|n| same_tree(&a.join(n), &b.join(n)));
    }
    false
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> Result<(), UndoError> {
    let json = serde_json::to_vec_pretty(manifest)
        .map_err(|e| UndoError::Failed(format!("I couldn't write the restore list ({e})")))?;
    crate::text::write_atomic(&dir.join("manifest.json"), &json)?;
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

/// Copies a file or folder, keeping permissions and modification times, as a
/// move between disks must look the same as a move on one disk.
pub fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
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
        // Last, so a read-only folder could still be filled, and so adding the
        // contents doesn't change the time.
        fs::set_permissions(to, meta.permissions())?;
        fs::File::open(to)?.set_modified(meta.modified()?)?;
    } else if meta.is_file() {
        fs::copy(from, to)?; // keeps the permissions
        fs::File::open(to)?.set_modified(meta.modified()?)?;
    } else {
        return Err(io::Error::other("it contains a special file I can't copy"));
    }
    Ok(())
}

// --------------------------------------------------------------- router

fn is_system_action(action: &str) -> bool {
    ["apps.", "system.", "packages."].iter().any(|p| action.starts_with(p))
}

/// Picks the undo method per action: system snapshots only for system-level
/// changes, and file staging or remembered settings for everything else.
pub struct RoutedUndo {
    system: Box<dyn UndoStore>,
    fallback: Box<dyn UndoStore>,
}

impl RoutedUndo {
    pub fn new(system: Box<dyn UndoStore>, fallback: Box<dyn UndoStore>) -> Self {
        RoutedUndo { system, fallback }
    }
}

#[async_trait]
impl UndoStore for RoutedUndo {
    fn can_undo(&self, action: &str) -> bool {
        if is_system_action(action) {
            self.system.can_undo(action)
        } else {
            self.fallback.can_undo(action)
        }
    }

    async fn before(&self, plan: &ActionPlan) -> Result<Snapshot, UndoError> {
        if is_system_action(&plan.action) {
            self.system.before(plan).await
        } else {
            self.fallback.before(plan).await
        }
    }

    async fn restore(&self, snap: &Snapshot) -> Result<(), UndoError> {
        match snap.kind {
            SnapshotKind::System => self.system.restore(snap).await,
            _ => self.fallback.restore(snap).await,
        }
    }
}

// ------------------------------------------------------------ detection

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
}

/// Picks btrfs snapshots when the root filesystem is btrfs and snapper exists.
pub fn detect_undo_store(staging: PathBuf, file_roots: RootsFn) -> Box<dyn UndoStore> {
    let is_btrfs = SystemRunner
        .run(&["findmnt", "-no", "FSTYPE", "/"])
        .map(|s| s.trim() == "btrfs")
        .unwrap_or(false);
    let fallback = FallbackUndo::new(staging)
        .with_runner(Arc::new(SystemRunner))
        .with_file_roots_fn(file_roots);
    if is_btrfs && on_path("snapper") {
        Box::new(RoutedUndo::new(
            Box::new(BtrfsSnapper { runner: Arc::new(SystemRunner) }),
            Box::new(fallback),
        ))
    } else {
        Box::new(fallback)
    }
}
