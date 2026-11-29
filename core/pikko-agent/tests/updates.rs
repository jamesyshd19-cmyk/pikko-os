use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pikko_agent::updates::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// ------------------------------------------------------------ versions

fn v(s: &str) -> Version {
    Version::parse(s).unwrap_or_else(|| panic!("{s} should parse"))
}

#[test]
fn versions_parse_with_or_without_a_v() {
    assert_eq!(v("v0.2.1"), v("0.2.1"));
    assert_eq!(v("1.10.0").to_string(), "1.10.0");
    assert_eq!(v("1.2.3+build.5"), v("1.2.3"));
    for bad in ["", "v", "1", "1.2", "1.2.x", "a.b.c", "1.2.3.4", "-1.2.3"] {
        assert!(Version::parse(bad).is_none(), "{bad} should not parse");
    }
}

#[test]
fn versions_compare_by_number_not_text() {
    assert!(v("0.10.0") > v("0.9.9"));
    assert!(v("1.0.0") > v("0.99.99"));
    assert!(v("0.2.1") > v("0.2.0"));
    assert!(v("0.2.0") == v("v0.2.0"));
}

#[test]
fn a_prerelease_is_older_than_its_release() {
    assert!(v("0.3.0-rc.1") < v("0.3.0"));
    assert!(v("0.3.0-rc.1") > v("0.2.9"));
}

#[test]
fn this_build_knows_its_own_version() {
    assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
}

// ------------------------------------------------------------ jitter

#[test]
fn jitter_stays_within_twenty_percent() {
    let base = Duration::from_secs(6 * 3600);
    assert_eq!(jittered(base, 0.0), base.mul_f64(0.8));
    assert_eq!(jittered(base, 0.5), base);
    assert!(jittered(base, 0.999_999) <= base.mul_f64(1.2));
    // Out-of-range draws are clamped, never stretch the wait.
    assert_eq!(jittered(base, -3.0), base.mul_f64(0.8));
    assert_eq!(jittered(base, 7.0), base.mul_f64(1.2));
    assert_eq!(jittered(base, f64::NAN), base);
    for _ in 0..1000 {
        let r = random_unit();
        assert!((0.0..1.0).contains(&r), "{r}");
        let d = jittered(base, r);
        assert!(d >= base.mul_f64(0.8) && d <= base.mul_f64(1.2));
    }
}

#[test]
fn the_schedule_matches_the_design() {
    assert_eq!(FIRST_CHECK_AFTER, Duration::from_secs(10 * 60));
    assert_eq!(CHECK_EVERY, Duration::from_secs(6 * 3600));
    assert_eq!(HTTP_TIMEOUT, Duration::from_secs(10));
    assert_eq!(BREW_TIMEOUT, Duration::from_secs(15 * 60));
    assert_eq!(LATEST_RELEASE_URL, "https://api.github.com/repos/pikkoos/pikko-os/releases/latest");
}

// ------------------------------------------------------------ decisions

#[test]
fn a_newer_tag_means_upgrade() {
    assert_eq!(decide(&v("0.2.0"), "v0.2.1"), Ok(Decision::Upgrade(v("0.2.1"))));
}

#[test]
fn the_same_or_an_older_tag_means_up_to_date() {
    assert_eq!(decide(&v("0.2.0"), "v0.2.0"), Ok(Decision::UpToDate));
    assert_eq!(decide(&v("0.2.0"), "v0.1.9"), Ok(Decision::UpToDate));
}

#[test]
fn a_tag_that_is_not_a_version_is_an_error_not_an_upgrade() {
    assert!(decide(&v("0.2.0"), "nightly").is_err());
}

// ------------------------------------------------------------ settings

fn env_from(pairs: &[(&str, &Path)]) -> impl Fn(&str) -> Option<OsString> {
    let map: Vec<(String, OsString)> =
        pairs.iter().map(|(k, p)| (k.to_string(), p.as_os_str().to_os_string())).collect();
    move |k| map.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

#[test]
fn settings_live_with_the_other_pikko_settings() {
    let home = Path::new("/home/a");
    assert_eq!(
        settings_path_from(&env_from(&[("HOME", home)])),
        Some(PathBuf::from("/home/a/.config/pikko/updates.toml"))
    );
    assert_eq!(
        settings_path_from(&env_from(&[("HOME", home), ("XDG_CONFIG_HOME", Path::new("/x"))])),
        Some(PathBuf::from("/x/pikko/updates.toml"))
    );
    assert_eq!(
        status_path_from(&env_from(&[("HOME", Path::new("/Users/a"))])),
        Some(PathBuf::from("/Users/a/Library/Caches/pikko/update-status.json"))
    );
    assert_eq!(settings_path_from(&env_from(&[])), None);
}

#[test]
fn updates_are_on_unless_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("cfg/pikko/updates.toml");
    assert!(load_auto_updates(&p), "missing file means on");
    save_auto_updates(&p, false).unwrap();
    assert!(!load_auto_updates(&p));
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "auto_updates = false\n");
    save_auto_updates(&p, true).unwrap();
    assert!(load_auto_updates(&p));
    std::fs::write(&p, "not toml at all [").unwrap();
    assert!(load_auto_updates(&p), "an unreadable file keeps the default");
}

#[test]
fn settings_files_are_private() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("new/pikko/updates.toml");
    save_auto_updates(&p, false).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&p), 0o600);
    assert_eq!(mode(p.parent().unwrap()), 0o700);
}

// ------------------------------------------------------------ status file

#[test]
fn status_round_trips_and_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("Caches/pikko/update-status.json");
    assert_eq!(load_status(&p), None);
    let s = UpdateStatus {
        checked_at_unix: 1_764_000_000,
        current: "0.2.0".into(),
        latest: Some("0.2.1".into()),
        outcome: CheckOutcome::Upgraded { to: "0.2.1".into() },
    };
    save_status(&p, &s).unwrap();
    assert_eq!(load_status(&p), Some(s));
    assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
    std::fs::write(&p, "{broken").unwrap();
    assert_eq!(load_status(&p), None);
}

#[test]
fn every_outcome_reads_as_plain_words() {
    let cases = [
        (CheckOutcome::UpToDate, "up to date"),
        (CheckOutcome::Upgraded { to: "0.2.1".into() }, "updated to 0.2.1"),
        (CheckOutcome::UpgradeFailed { to: "0.2.1".into(), message: "boom".into() }, "boom"),
        (CheckOutcome::CheckFailed { message: "offline".into() }, "offline"),
        (CheckOutcome::NoBrew, "Homebrew"),
    ];
    for (o, want) in cases {
        assert!(o.words().contains(want), "{:?} -> {}", o, o.words());
    }
}

// ------------------------------------------------------------ GitHub

#[tokio::test]
async fn the_latest_tag_is_read_without_identifiers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/repos/pikkoos/pikko-os/releases/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "tag_name": "v0.2.1", "name": "Pikko v0.2.1"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let url = format!("{}/repos/pikkoos/pikko-os/releases/latest", server.uri());
    let src = GithubLatest::new(url, "0.2.0").unwrap();
    assert_eq!(src.latest_tag().await, Ok("v0.2.1".to_string()));

    let reqs = server.received_requests().await.unwrap();
    let h = &reqs[0].headers;
    assert_eq!(h.get("user-agent").unwrap(), "pikko-agentd/0.2.0");
    assert!(h.get("cookie").is_none());
    assert!(h.get("authorization").is_none());
    assert!(reqs[0].url.query().is_none());
}

#[tokio::test]
async fn a_server_error_or_odd_body_is_a_quiet_failure() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/500"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/odd"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&server)
        .await;
    for p in ["/500", "/odd"] {
        let src = GithubLatest::new(format!("{}{p}", server.uri()), "0.2.0").unwrap();
        assert!(src.latest_tag().await.is_err(), "{p}");
    }
}

#[tokio::test]
async fn a_slow_server_times_out() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"tag_name": "v9.9.9"}))
                .set_delay(Duration::from_secs(3)),
        )
        .mount(&server)
        .await;
    let src = GithubLatest::with_timeout(server.uri(), "0.2.0", Duration::from_millis(200)).unwrap();
    let started = std::time::Instant::now();
    assert!(src.latest_tag().await.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
}

// ------------------------------------------------------------ brew

#[test]
fn brew_is_found_in_the_two_standard_places_only() {
    let only = |want: &'static str| move |p: &Path| p == Path::new(want);
    assert_eq!(find_brew(&only("/opt/homebrew/bin/brew")), Some(PathBuf::from("/opt/homebrew/bin/brew")));
    assert_eq!(find_brew(&only("/usr/local/bin/brew")), Some(PathBuf::from("/usr/local/bin/brew")));
    assert_eq!(find_brew(&|_| true), Some(PathBuf::from("/opt/homebrew/bin/brew")));
    assert_eq!(find_brew(&|_| false), None);
}

#[test]
fn the_upgrade_command_is_fixed() {
    let inv = brew_upgrade(PathBuf::from("/opt/homebrew/bin/brew"));
    assert_eq!(inv.program, PathBuf::from("/opt/homebrew/bin/brew"));
    assert_eq!(inv.args, vec!["upgrade".to_string(), "pikkoos/tap/pikko".to_string()]);
    assert_eq!(inv.set_env, vec![("NONINTERACTIVE".to_string(), "1".to_string())]);
    assert_eq!(inv.remove_env, vec!["HOMEBREW_NO_INSTALL_CLEANUP".to_string()]);
    assert_eq!(inv.timeout, BREW_TIMEOUT);
}

#[test]
fn the_process_runner_reports_success_failure_and_timeouts() {
    let inv = |program: &str, args: &[&str], timeout_ms: u64| Invocation {
        program: PathBuf::from(program),
        args: args.iter().map(|s| s.to_string()).collect(),
        set_env: vec![("PIKKO_T".into(), "yes".into())],
        remove_env: vec!["HOME".into()],
        timeout: Duration::from_millis(timeout_ms),
    };
    assert_eq!(ProcessRunner.run(&inv("/usr/bin/true", &[], 5000)), Ok(()));
    assert!(ProcessRunner.run(&inv("/usr/bin/false", &[], 5000)).is_err());
    let started = std::time::Instant::now();
    let err = ProcessRunner.run(&inv("/bin/sleep", &["5"], 200)).unwrap_err();
    assert!(err.contains("took too long"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(ProcessRunner.run(&inv("/nonexistent/brew", &[], 1000)).is_err());
    // The environment is set exactly as asked: env prints it.
    let out = std::env::temp_dir().join(format!("pikko-env-{}", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let script = format!("env > {}", out.display());
    ProcessRunner.run(&inv("/bin/sh", &["-c", &script], 5000)).unwrap();
    let env = std::fs::read_to_string(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    assert!(env.contains("PIKKO_T=yes"));
    assert!(!env.lines().any(|l| l.starts_with("HOME=")));
}

// ------------------------------------------------------------ one check

struct FakeSource {
    answer: Result<String, String>,
    calls: AtomicUsize,
}

#[async_trait]
impl ReleaseSource for FakeSource {
    async fn latest_tag(&self) -> Result<String, String> {
        self.calls.fetch_add(1, SeqCst);
        self.answer.clone()
    }
}

#[derive(Default)]
struct FakeRunner {
    fail: Option<String>,
    seen: Mutex<Vec<Invocation>>,
}

impl Runner for FakeRunner {
    fn run(&self, inv: &Invocation) -> Result<(), String> {
        self.seen.lock().unwrap().push(inv.clone());
        match &self.fail {
            Some(m) => Err(m.clone()),
            None => Ok(()),
        }
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    updater: Updater,
    source: Arc<FakeSource>,
    runner: Arc<FakeRunner>,
}

fn setup(answer: Result<&str, &str>, runner: FakeRunner, brew: bool) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let source = Arc::new(FakeSource {
        answer: answer.map(String::from).map_err(String::from),
        calls: AtomicUsize::new(0),
    });
    let runner = Arc::new(runner);
    let updater = Updater {
        current: v("0.2.0"),
        settings: dir.path().join("updates.toml"),
        status: dir.path().join("update-status.json"),
        source: source.clone(),
        runner: runner.clone(),
        brew: brew.then(|| PathBuf::from("/opt/homebrew/bin/brew")),
        upgrading: Default::default(),
    };
    Setup { _dir: dir, updater, source, runner }
}

#[tokio::test]
async fn turned_off_means_no_network_and_no_upgrade() {
    let s = setup(Ok("v0.3.0"), FakeRunner::default(), true);
    save_auto_updates(&s.updater.settings, false).unwrap();
    assert_eq!(s.updater.check_once().await, None);
    assert_eq!(s.source.calls.load(SeqCst), 0);
    assert!(s.runner.seen.lock().unwrap().is_empty());
    assert_eq!(load_status(&s.updater.status), None);
}

#[tokio::test]
async fn a_newer_release_runs_brew_upgrade_once_and_records_it() {
    let s = setup(Ok("v0.2.1"), FakeRunner::default(), true);
    let st = s.updater.check_once().await.unwrap();
    assert_eq!(st.outcome, CheckOutcome::Upgraded { to: "0.2.1".into() });
    assert_eq!(st.current, "0.2.0");
    assert_eq!(st.latest.as_deref(), Some("0.2.1"));
    let seen = s.runner.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0], brew_upgrade(PathBuf::from("/opt/homebrew/bin/brew")));
    assert_eq!(load_status(&s.updater.status), Some(st));
    assert!(!s.updater.upgrading.load(SeqCst), "the busy flag is cleared afterwards");
}

#[tokio::test]
async fn up_to_date_runs_nothing() {
    let s = setup(Ok("v0.2.0"), FakeRunner::default(), true);
    let st = s.updater.check_once().await.unwrap();
    assert_eq!(st.outcome, CheckOutcome::UpToDate);
    assert!(s.runner.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_network_failure_is_recorded_quietly() {
    let s = setup(Err("offline"), FakeRunner::default(), true);
    let st = s.updater.check_once().await.unwrap();
    assert!(matches!(st.outcome, CheckOutcome::CheckFailed { .. }), "{:?}", st.outcome);
    assert_eq!(st.latest, None);
    assert!(s.runner.seen.lock().unwrap().is_empty());
    assert_eq!(load_status(&s.updater.status), Some(st));
}

#[tokio::test]
async fn a_failed_upgrade_is_recorded() {
    let runner = FakeRunner { fail: Some("brew said no".into()), ..Default::default() };
    let s = setup(Ok("v0.2.1"), runner, true);
    let st = s.updater.check_once().await.unwrap();
    assert_eq!(
        st.outcome,
        CheckOutcome::UpgradeFailed { to: "0.2.1".into(), message: "brew said no".into() }
    );
    assert!(!s.updater.upgrading.load(SeqCst));
}

#[tokio::test]
async fn without_brew_nothing_runs() {
    let s = setup(Ok("v0.2.1"), FakeRunner::default(), false);
    let st = s.updater.check_once().await.unwrap();
    assert_eq!(st.outcome, CheckOutcome::NoBrew);
    assert!(s.runner.seen.lock().unwrap().is_empty());
}

// ------------------------------------------------------------ Ubuntu drop-in

#[test]
fn the_drop_in_adds_pikko_to_unattended_upgrades() {
    assert_eq!(APT_DROPIN, "52pikko-auto-updates");
    assert!(APT_DROPIN_CONTENT.contains(r#"Unattended-Upgrade::Origins-Pattern {"#));
    assert!(APT_DROPIN_CONTENT.contains(r#""origin=Pikko,codename=stable";"#));
}

#[test]
fn turning_ubuntu_updates_off_and_on_renames_the_drop_in() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert_eq!(apt_state(d), AptState::Missing);
    std::fs::write(d.join(APT_DROPIN), APT_DROPIN_CONTENT).unwrap();
    assert_eq!(apt_state(d), AptState::On);

    apt_set(d, false).unwrap();
    assert_eq!(apt_state(d), AptState::Off);
    assert!(!d.join(APT_DROPIN).exists());
    assert_eq!(std::fs::read_to_string(d.join(APT_DROPIN_DISABLED)).unwrap(), APT_DROPIN_CONTENT);
    apt_set(d, false).unwrap(); // already off is fine
    assert_eq!(apt_state(d), AptState::Off);

    apt_set(d, true).unwrap();
    assert_eq!(apt_state(d), AptState::On);
    assert!(!d.join(APT_DROPIN_DISABLED).exists());
    assert_eq!(std::fs::read_to_string(d.join(APT_DROPIN)).unwrap(), APT_DROPIN_CONTENT);
}

#[test]
fn turning_on_with_nothing_there_writes_the_standard_drop_in() {
    let dir = tempfile::tempdir().unwrap();
    apt_set(dir.path(), true).unwrap();
    let p = dir.path().join(APT_DROPIN);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), APT_DROPIN_CONTENT);
    assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o644);
}

#[test]
fn a_stray_disabled_copy_is_cleared_when_both_exist() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join(APT_DROPIN), APT_DROPIN_CONTENT).unwrap();
    std::fs::write(d.join(APT_DROPIN_DISABLED), "old").unwrap();
    assert_eq!(apt_state(d), AptState::On);
    apt_set(d, true).unwrap();
    assert!(!d.join(APT_DROPIN_DISABLED).exists());
    apt_set(d, false).unwrap();
    assert_eq!(std::fs::read_to_string(d.join(APT_DROPIN_DISABLED)).unwrap(), APT_DROPIN_CONTENT);
}

#[test]
fn without_permission_the_answer_is_needs_root() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join(APT_DROPIN), APT_DROPIN_CONTENT).unwrap();
    std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o555)).unwrap();
    let root = std::fs::write(d.join("probe"), b"").is_ok(); // root writes anywhere
    let r = apt_set(d, false);
    std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !root {
        assert!(matches!(r, Err(AptError::NeedsRoot("off"))), "{r:?}");
    }
    assert!(AptError::NeedsRoot("off").to_string().contains("sudo pikko updates off"));
}
