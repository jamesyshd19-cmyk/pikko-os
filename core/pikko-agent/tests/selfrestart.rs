use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use pikko_agent::selfrestart::*;

#[test]
fn the_check_runs_every_minute_and_approvals_get_ten_minutes() {
    assert_eq!(CHECK_EVERY, Duration::from_secs(60));
    assert_eq!(APPROVAL_GRACE, Duration::from_secs(10 * 60));
    assert_eq!(RESTART_EXIT_CODE, 75, "EX_TEMPFAIL");
}

#[test]
fn restart_only_when_idle() {
    let just = Duration::from_secs(1);
    assert!(should_restart(just, 0, 0, false));
    assert!(!should_restart(just, 1, 0, false), "never mid-request");
    assert!(!should_restart(just, 0, 0, true), "never while an update is running");
    assert!(!should_restart(just, 0, 2, false), "waits for pending approvals");
}

#[test]
fn pending_approvals_wait_at_most_the_grace_period() {
    assert!(!should_restart(APPROVAL_GRACE - Duration::from_secs(1), 0, 1, false));
    assert!(should_restart(APPROVAL_GRACE, 0, 1, false));
    // ...but even then never mid-request.
    assert!(!should_restart(APPROVAL_GRACE * 3, 1, 1, false));
}

#[test]
fn an_untouched_program_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("agentd");
    std::fs::write(&exe, b"one").unwrap();
    let mut w = ExeWatch::new(exe.clone());
    assert_eq!(w.replaced_for(Instant::now()), None);
}

#[test]
fn a_program_replaced_by_rename_is_noticed_and_timed_from_first_sight() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("agentd");
    std::fs::write(&exe, b"one").unwrap();
    let mut w = ExeWatch::new(exe.clone());
    // What dpkg and brew do: write a new file, then rename it into place.
    std::fs::write(dir.path().join("agentd.new"), b"two").unwrap();
    std::fs::rename(dir.path().join("agentd.new"), &exe).unwrap();
    let t0 = Instant::now();
    assert_eq!(w.replaced_for(t0), Some(Duration::ZERO));
    assert_eq!(w.replaced_for(t0 + Duration::from_secs(90)), Some(Duration::from_secs(90)));
}

#[test]
fn a_symlink_that_now_points_elsewhere_counts_as_replaced() {
    // Homebrew: opt/pikko -> Cellar/pikko/<version>, flipped on upgrade.
    let dir = tempfile::tempdir().unwrap();
    let (a, b, link) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("agentd"));
    std::fs::write(&a, b"a").unwrap();
    std::fs::write(&b, b"b").unwrap();
    std::os::unix::fs::symlink(&a, &link).unwrap();
    let mut w = ExeWatch::new(link.clone());
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&b, &link).unwrap();
    assert!(w.replaced_for(Instant::now()).is_some());
}

#[test]
fn a_program_that_vanished_is_not_a_reason_to_restart() {
    // Removing the package must not make the daemon exit into a missing file.
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("agentd");
    std::fs::write(&exe, b"one").unwrap();
    let mut w = ExeWatch::new(exe.clone());
    std::fs::remove_file(&exe).unwrap();
    assert_eq!(w.replaced_for(Instant::now()), None);
}

#[test]
fn in_flight_counts_requests_while_they_run() {
    let count = Arc::new(AtomicUsize::new(0));
    {
        let _a = InFlight::enter(&count);
        let _b = InFlight::enter(&count);
        assert_eq!(count.load(SeqCst), 2);
    }
    assert_eq!(count.load(SeqCst), 0);
}
