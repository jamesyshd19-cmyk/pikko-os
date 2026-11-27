use pikko_agent::{Policy, Tier};

#[test]
fn defaults_match_spec() {
    let p = Policy::defaults();
    assert_eq!(p.tier_for("audio.volume"), Tier::JustDoesIt);
    assert_eq!(p.tier_for("display.brightness"), Tier::JustDoesIt);
    assert_eq!(p.tier_for("network.wifi.connect"), Tier::JustDoesIt);
    assert_eq!(p.tier_for("storage.delete"), Tier::AsksFirst);
    assert_eq!(p.tier_for("apps.install"), Tier::AsksFirst);
    assert_eq!(p.tier_for("online.send"), Tier::AsksFirst);
    assert_eq!(p.tier_for("auth.password"), Tier::UserOnly);
}

#[test]
fn unknown_action_is_asks_first() {
    assert_eq!(Policy::defaults().tier_for("x.y"), Tier::AsksFirst);
}

#[test]
fn user_only_cannot_be_changed() {
    let mut p = Policy::defaults();
    assert!(p.set("auth.password", Tier::JustDoesIt).is_err());
    assert!(p.set("storage.delete", Tier::UserOnly).is_err());
}

#[test]
fn user_override_round_trips_through_toml() {
    let mut p = Policy::defaults();
    p.set("display.brightness", Tier::AsksFirst).unwrap();
    assert_eq!(
        Policy::from_toml(&p.to_toml()).unwrap().tier_for("display.brightness"),
        Tier::AsksFirst
    );
}

#[test]
fn storage_delete_can_never_just_do_it() {
    let mut p = Policy::defaults();
    p.set("storage.delete", Tier::JustDoesIt).unwrap();
    assert_eq!(p.tier_for("storage.delete"), Tier::AsksFirst);
    p.set("storage.*", Tier::JustDoesIt).unwrap();
    assert_eq!(p.tier_for("storage.delete"), Tier::AsksFirst);
    assert_eq!(p.tier_for("storage.purge"), Tier::AsksFirst);
    assert_eq!(p.tier_for("apps.install"), Tier::AsksFirst);
}

#[test]
fn wildcard_override_never_beats_a_more_specific_default() {
    let mut p = Policy::defaults();
    p.set("storage.*", Tier::Off).unwrap();
    assert_eq!(p.tier_for("storage.delete"), Tier::AsksFirst);
    p.set("display.*", Tier::Off).unwrap();
    // Same specificity as the default, so the user's choice wins.
    assert_eq!(p.tier_for("display.brightness"), Tier::Off);
    p.set("audio.*", Tier::AsksFirst).unwrap();
    assert_eq!(p.tier_for("audio.volume"), Tier::AsksFirst);
}

#[test]
fn a_bad_entry_does_not_reset_the_other_settings() {
    let text = r#"
[tiers]
"auth.password" = "just_does_it"
"audio.volume" = "off"
"display.brightness" = "user_only"
"printers.*" = "asks_first"
"#;
    let p = Policy::from_toml(text).unwrap();
    assert_eq!(p.tier_for("auth.password"), Tier::UserOnly);
    assert_eq!(p.tier_for("audio.volume"), Tier::Off);
    assert_eq!(p.tier_for("display.brightness"), Tier::JustDoesIt);
    assert_eq!(p.tier_for("printers.add"), Tier::AsksFirst);
}

#[test]
fn unknown_tier_words_are_skipped_too() {
    let p = Policy::from_toml("[tiers]\n\"audio.volume\" = \"sometimes\"\n\"display.brightness\" = \"off\"\n").unwrap();
    assert_eq!(p.tier_for("audio.volume"), Tier::JustDoesIt);
    assert_eq!(p.tier_for("display.brightness"), Tier::Off);
}

mod damaged_settings_file {
    use pikko_agent::tier::{load_policy, save_policy, Policy, Tier};

    fn with_off_volume() -> Policy {
        let mut p = Policy::defaults();
        p.set("audio.volume", Tier::Off).unwrap();
        p
    }

    #[test]
    fn broken_file_falls_back_to_last_saved_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.toml");
        save_policy(&path, &with_off_volume()).unwrap();
        save_policy(&path, &with_off_volume()).unwrap(); // second save leaves a .bak of the first
        std::fs::write(&path, "tiers = { \"audio.volume\" = ").unwrap(); // half-written by a power cut
        let (p, notice) = load_policy(&path);
        assert_eq!(p.tier_for("audio.volume"), Tier::Off, "the user's Off must survive");
        assert!(notice.unwrap().contains("last saved"));
    }

    #[test]
    fn broken_file_without_backup_asks_before_everything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.toml");
        std::fs::write(&path, "not [valid toml").unwrap();
        let (p, notice) = load_policy(&path);
        assert_eq!(p.tier_for("audio.volume"), Tier::AsksFirst);
        assert_eq!(p.tier_for("display.brightness"), Tier::AsksFirst);
        assert!(notice.unwrap().contains("ask before"));
        assert!(dir.path().join("policy.toml.broken").exists(), "the damaged file is kept for inspection");
    }

    #[test]
    fn missing_file_uses_defaults_quietly() {
        let dir = tempfile::tempdir().unwrap();
        let (p, notice) = load_policy(&dir.path().join("policy.toml"));
        assert_eq!(p.tier_for("audio.volume"), Tier::JustDoesIt);
        assert!(notice.is_none());
    }

    #[test]
    fn save_is_atomic_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.toml");
        save_policy(&path, &with_off_volume()).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".tmp")).collect();
        assert!(leftovers.is_empty());
        assert_eq!(load_policy(&path).0.tier_for("audio.volume"), Tier::Off);
    }
}

mod safe_mode {
    use pikko_agent::tier::{load_policy, save_policy, Policy, Tier};

    #[test]
    fn an_unreadable_file_is_treated_as_damaged_not_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.toml");
        std::fs::write(&path, [0xff, 0xfe, 0x00, 0x80]).unwrap(); // not valid UTF-8
        let (p, notice) = load_policy(&path);
        assert_eq!(p.tier_for("audio.volume"), Tier::AsksFirst);
        assert!(notice.is_some());
        assert!(dir.path().join("policy.toml.broken").exists());
    }

    #[test]
    fn safe_mode_survives_set_tier_and_restarts_until_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.toml");
        std::fs::write(&path, "not [valid").unwrap();
        let (mut p, _) = load_policy(&path);
        assert!(p.is_safe_mode());
        // An ordinary change does not leave safe mode.
        p.set("audio.volume", Tier::JustDoesIt).unwrap();
        p.set("display.brightness", Tier::JustDoesIt).unwrap();
        assert_eq!(p.tier_for("audio.volume"), Tier::AsksFirst);
        save_policy(&path, &p).unwrap();
        // Not even after a restart, and not when the broken file is gone.
        let (again, _) = load_policy(&path);
        assert_eq!(again.tier_for("audio.volume"), Tier::AsksFirst);
        // Even the first restart after detection (no new save) keeps it.
        std::fs::write(&path, "not [valid").unwrap();
        let _ = load_policy(&path);
        let (third, _) = load_policy(&path);
        assert!(third.is_safe_mode());
        // Only the user's confirmation clears it.
        let mut p = again;
        p.clear_safe_mode();
        assert_eq!(p.tier_for("audio.volume"), Tier::JustDoesIt);
        save_policy(&path, &p).unwrap();
        assert!(!load_policy(&path).0.is_safe_mode());
    }
}
