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
