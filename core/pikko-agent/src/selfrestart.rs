//! Restarting into a newly installed version, but only when idle.
//!
//! An update (dpkg or brew) swaps the agentd file on disk while the old
//! process keeps running. The daemon notices because the file at its path is
//! no longer the one it started from (different device, inode or mtime), and
//! exits with code 75 once nothing is in flight. systemd (`Restart=always`) or
//! launchd (`KeepAlive`) then starts the new version.
//!
//! Pending approvals live in memory only and expire after ten minutes anyway,
//! so the daemon waits up to [`APPROVAL_GRACE`] for them to be answered before
//! restarting. It never exits during a request or while brew is running.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

pub const CHECK_EVERY: Duration = Duration::from_secs(60);
pub const APPROVAL_GRACE: Duration = Duration::from_secs(10 * 60);
/// EX_TEMPFAIL. Not 0, so a unit with `Restart=on-failure` (an older unit
/// file) restarts agentd too; `Restart=always` and launchd `KeepAlive` do anyway.
pub const RESTART_EXIT_CODE: u8 = 75;

/// What identifies one version of the program file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExeStamp {
    dev: u64,
    ino: u64,
    mtime: i64,
    mtime_nsec: i64,
}

/// Follows symlinks, so a Homebrew `opt/` link that now points at a new
/// version counts as a new file.
pub fn stamp(path: &Path) -> Option<ExeStamp> {
    let m = std::fs::metadata(path).ok()?;
    Some(ExeStamp { dev: m.dev(), ino: m.ino(), mtime: m.mtime(), mtime_nsec: m.mtime_nsec() })
}

pub struct ExeWatch {
    path: PathBuf,
    original: Option<ExeStamp>,
    first_seen: Option<Instant>,
}

impl ExeWatch {
    pub fn new(path: PathBuf) -> Self {
        let original = stamp(&path);
        ExeWatch { path, original, first_seen: None }
    }

    /// The program file this daemon started from, as captured at start.
    pub fn current() -> Option<Self> {
        std::env::current_exe().ok().map(Self::new)
    }

    /// How long ago (by `now`) the replacement was first noticed, or `None` if
    /// the file is unchanged. A missing file is not a replacement: removing
    /// the package must not make the daemon exit into nothing.
    pub fn replaced_for(&mut self, now: Instant) -> Option<Duration> {
        let original = self.original?;
        let replaced = matches!(stamp(&self.path), Some(s) if s != original);
        if !replaced && self.first_seen.is_none() {
            return None;
        }
        let first = *self.first_seen.get_or_insert(now);
        Some(now.saturating_duration_since(first))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Restart only when no request is running and no update is running. Pending
/// approvals hold the restart back for at most [`APPROVAL_GRACE`].
pub fn should_restart(replaced_for: Duration, in_flight: usize, pending: usize, updating: bool) -> bool {
    in_flight == 0 && !updating && (pending == 0 || replaced_for >= APPROVAL_GRACE)
}

/// Counts a request as in flight for as long as this value lives.
pub struct InFlight(Arc<AtomicUsize>);

impl InFlight {
    pub fn enter(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, SeqCst);
        InFlight(count.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
