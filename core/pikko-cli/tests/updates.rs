//! `pikko updates status|on|off` works without the daemon.

use std::path::Path;
use std::process::Command;

fn pikko(env: &[(&str, &Path)], args: &[&str]) -> (i32, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pikko"));
    // No socket anywhere: these commands must not need the daemon.
    cmd.env_remove("PIKKO_SOCKET").env_remove("XDG_RUNTIME_DIR").env_remove("XDG_CONFIG_HOME");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.args(args).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;

    #[test]
    fn status_shows_on_version_and_no_check_yet() {
        let home = tempfile::tempdir().unwrap();
        let (code, out) = pikko(&[("HOME", home.path())], &["updates", "status"]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("Automatic updates: on"), "{out}");
        assert!(out.contains(env!("CARGO_PKG_VERSION")), "{out}");
        assert!(out.contains("Last check: not yet"), "{out}");
        // Plain `pikko updates` is the same as status.
        assert_eq!(pikko(&[("HOME", home.path())], &["updates"]).1, out);
    }

    #[test]
    fn off_and_on_write_the_settings_file() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(".config/pikko/updates.toml");
        let (code, out) = pikko(&[("HOME", home.path())], &["updates", "off"]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "auto_updates = false\n");
        assert!(pikko(&[("HOME", home.path())], &["updates", "status"]).1.contains("Automatic updates: off"));
        pikko(&[("HOME", home.path())], &["updates", "on"]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "auto_updates = true\n");
    }

    #[test]
    fn status_reports_the_last_check() {
        let home = tempfile::tempdir().unwrap();
        let status = pikko_agent::updates::UpdateStatus {
            checked_at_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            current: "0.2.0".into(),
            latest: Some("0.2.0".into()),
            outcome: pikko_agent::updates::CheckOutcome::CheckFailed { message: "no answer\u{1b}[31m".into() },
        };
        pikko_agent::updates::save_status(&home.path().join("Library/Caches/pikko/update-status.json"), &status)
            .unwrap();
        let (_, out) = pikko(&[("HOME", home.path())], &["updates", "status"]);
        assert!(out.contains("Last check: just now: couldn't check for updates: no answer"), "{out}");
        assert!(!out.contains('\u{1b}'), "control characters are stripped: {out:?}");
    }
}

#[cfg(target_os = "linux")]
mod ubuntu {
    use super::*;
    use pikko_agent::updates::{APT_DROPIN, APT_DROPIN_CONTENT, APT_DROPIN_DISABLED};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn status_off_and_on_use_the_apt_drop_in() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join(APT_DROPIN), APT_DROPIN_CONTENT).unwrap();
        let env = [("PIKKO_APT_CONF_DIR", d)];
        let (code, out) = pikko(&env, &["updates", "status"]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("Automatic updates: on"), "{out}");
        assert!(out.contains(env!("CARGO_PKG_VERSION")), "{out}");

        let (code, out) = pikko(&env, &["updates", "off"]);
        assert_eq!(code, 0, "{out}");
        assert!(d.join(APT_DROPIN_DISABLED).exists() && !d.join(APT_DROPIN).exists());
        assert!(pikko(&env, &["updates"]).1.contains("Automatic updates: off"));

        pikko(&env, &["updates", "on"]);
        assert!(d.join(APT_DROPIN).exists() && !d.join(APT_DROPIN_DISABLED).exists());
    }

    #[test]
    fn without_root_it_says_to_use_sudo() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join(APT_DROPIN), APT_DROPIN_CONTENT).unwrap();
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o555)).unwrap();
        let root = std::fs::write(d.join("probe"), b"").is_ok();
        let (code, out) = pikko(&[("PIKKO_APT_CONF_DIR", d)], &["updates", "off"]);
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !root {
            assert_eq!(code, 1, "{out}");
            assert!(out.contains("sudo pikko updates off"), "{out}");
        }
    }

    #[test]
    fn without_the_package_it_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (code, out) = pikko(&[("PIKKO_APT_CONF_DIR", dir.path())], &["updates", "status"]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("not set up"), "{out}");
    }
}
