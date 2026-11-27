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
