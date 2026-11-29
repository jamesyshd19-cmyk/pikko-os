use pikko_agent::computer::*;
use serde_json::json;

fn el(role: &str, name: &str) -> Element {
    Element {
        id: ElementId("e1".into()),
        role: role.into(),
        name: name.into(),
        frame: Rect { x: 10.0, y: 10.0, width: 80.0, height: 20.0 },
        secure: false,
        enabled: true,
        app_bundle: "com.apple.mail".into(),
        window_title: "Inbox".into(),
    }
}

fn screens() -> Vec<Rect> {
    vec![Rect { x: 0.0, y: 0.0, width: 1440.0, height: 900.0 }]
}

fn click(id: &str) -> ComputerAction {
    ComputerAction::Click { target: Target::Element(ElementId(id.into())), button: Button::Left, count: 1 }
}

fn judge_click(e: &Element) -> Verdict {
    judge(&click("e1"), Some(e), None, &screens(), &NeverShow::default())
}

#[test]
fn click_send_button_asks_first() {
    assert!(matches!(judge_click(&el("AXButton", "Send")), Verdict::AskFirst { .. }));
}

#[test]
fn click_plain_toggle_allowed() {
    assert_eq!(judge_click(&el("AXCheckBox", "Dark mode")), Verdict::Allow);
}

#[test]
fn type_into_secure_field_hands_over() {
    let mut f = el("AXSecureTextField", "Field");
    f.secure = true;
    let v = judge(&ComputerAction::Type { text: "x".into() }, None, Some(&f), &screens(), &NeverShow::default());
    assert!(matches!(v, Verdict::HandOver { ref reason } if reason.starts_with("This needs you: ")));
}

#[test]
fn password_named_field_hands_over() {
    let f = el("AXTextField", "Account Password");
    let v = judge(&ComputerAction::Type { text: "x".into() }, None, Some(&f), &screens(), &NeverShow::default());
    assert!(matches!(v, Verdict::HandOver { .. }));
    assert!(matches!(judge_click(&el("AXTextField", "Card number")), Verdict::HandOver { .. }));
}

#[test]
fn sign_in_window_hands_over() {
    let mut e = el("AXButton", "Continue");
    e.window_title = "Sign In to Example".into();
    assert!(matches!(judge_click(&e), Verdict::HandOver { .. }));
    let mut a = el("AXButton", "OK");
    a.app_bundle = "com.apple.SecurityAgent".into();
    a.window_title = "Authentication".into();
    assert!(matches!(judge_click(&a), Verdict::HandOver { .. }));
}

#[test]
fn click_in_never_show_app_rejected() {
    let mut e = el("AXButton", "Copy");
    e.app_bundle = "com.1password.1password".into();
    assert!(matches!(judge_click(&e), Verdict::Reject { .. }));
    let mut p = el("AXButton", "Go");
    p.window_title = "New Incognito tab".into();
    assert!(matches!(judge_click(&p), Verdict::Reject { .. }));
}

#[test]
fn never_show_file_is_editable() {
    let ns = NeverShow::from_toml("bundle_ids = [\"com.example.vault\"]").unwrap();
    let mut e = el("AXButton", "Open");
    e.app_bundle = "com.example.vault".into();
    assert!(matches!(judge(&click("e1"), Some(&e), None, &screens(), &ns), Verdict::Reject { .. }));
    assert!(NeverShow::from_toml("bundle_ids = 3").is_err());
}

#[test]
fn offscreen_point_rejected() {
    let a = ComputerAction::Click { target: Target::Point(Point { x: 5000.0, y: 10.0 }), button: Button::Left, count: 1 };
    assert!(matches!(judge(&a, None, None, &screens(), &NeverShow::default()), Verdict::Reject { .. }));
    let on = ComputerAction::Click { target: Target::Point(Point { x: 50.0, y: 10.0 }), button: Button::Left, count: 1 };
    assert_eq!(judge(&on, None, None, &screens(), &NeverShow::default()), Verdict::Allow);
    let d = ComputerAction::Drag { from: Point { x: 1.0, y: 1.0 }, to: Point { x: -4.0, y: 1.0 } };
    assert!(matches!(judge(&d, None, None, &screens(), &NeverShow::default()), Verdict::Reject { .. }));
}

#[test]
fn press_not_in_allow_list_rejected() {
    let q = ComputerAction::Press { combo: "cmd+q".into() };
    assert!(matches!(judge(&q, None, None, &screens(), &NeverShow::default()), Verdict::Reject { .. }));
    let ok = ComputerAction::Press { combo: "cmd+c".into() };
    assert_eq!(judge(&ok, None, None, &screens(), &NeverShow::default()), Verdict::Allow);
}

#[test]
fn parse_rejects_unknown_tool() {
    assert_eq!(parse_action("computer__system__shutdown", &json!({})).unwrap_err(), "I can't do that on screen.");
}

#[test]
fn parse_maps_known_tools() {
    let a = parse_action("computer__pointer__click", &json!({"element": "e7", "button": "right", "count": 2})).unwrap();
    assert_eq!(a, ComputerAction::Click { target: Target::Element(ElementId("e7".into())), button: Button::Right, count: 2 });
    let a = parse_action("computer__pointer__click", &json!({"x": 3, "y": 4})).unwrap();
    assert_eq!(a, ComputerAction::Click { target: Target::Point(Point { x: 3.0, y: 4.0 }), button: Button::Left, count: 1 });
    assert!(parse_action("computer__pointer__click", &json!({"element": "e", "count": 3})).is_err());
    assert!(parse_action("computer__pointer__scroll", &json!({"direction": "up", "amount": 11})).is_err());
    assert!(matches!(
        parse_action("computer__pointer__scroll", &json!({"direction": "down", "amount": 3})).unwrap(),
        ComputerAction::Scroll { dir: Dir::Down, amount: 3, element: None }
    ));
    assert_eq!(
        parse_action("computer__session__give_up", &json!({"reason": "stuck"})).unwrap(),
        ComputerAction::GiveUp { reason: "stuck".into() }
    );
}

#[test]
fn risky_words_match_whole_words_only() {
    assert!(matches!(judge_click(&el("AXButton", "Order now")), Verdict::AskFirst { .. }));
    assert_eq!(judge_click(&el("AXButton", "Border")), Verdict::Allow);
}
