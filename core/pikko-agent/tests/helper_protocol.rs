//! The helper socket protocol, end to end: RemoteHelper talks to an
//! in-process server backed by FakeHelper. Nothing real is touched.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pikko_agent::computer::{
    BarState, Button, Capture, ComputerAction, Dir, Element, ElementId, FakeHelper, HelperError,
    HelperEvent, InputHelper, Permission, Point, Rect, RemoteHelper, Request, Response, Target,
    serve_connection,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

/// A short socket path: macOS socket paths must stay under 104 bytes.
fn short_dir() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("pk").tempdir_in("/tmp").unwrap()
}

fn serve(fake: Arc<FakeHelper>, path: &PathBuf) -> tokio::task::JoinHandle<()> {
    let listener = UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let fake = fake.clone();
            tokio::spawn(async move { serve_connection(&*fake, stream).await });
        }
    })
}

fn el(id: &str, role: &str, name: &str) -> Element {
    Element {
        id: ElementId(id.into()),
        role: role.into(),
        name: name.into(),
        frame: Rect { x: 10.0, y: 20.0, width: 30.5, height: 40.25 },
        secure: role == "AXSecureTextField",
        enabled: true,
        app_bundle: "com.apple.finder".into(),
        window_title: "Downloads".into(),
        default_button: name == "OK",
    }
}

fn cap(bytes: &[u8]) -> Capture {
    Capture { png: bytes.to_vec(), origin: Point { x: -1440.0, y: 0.0 }, scale: 2.0 }
}

#[tokio::test]
async fn every_method_round_trips() {
    let dir = short_dir();
    let path = dir.path().join("h.sock");
    let fake = Arc::new(FakeHelper::new());
    let _server = serve(fake.clone(), &path);
    let remote = RemoteHelper::new(&path);

    let screens = vec![
        Rect { x: 0.0, y: 0.0, width: 1512.0, height: 982.0 },
        Rect { x: -1440.0, y: 0.0, width: 1440.0, height: 900.0 },
    ];
    fake.set_screens(screens.clone());
    let elements = vec![el("812:0.1", "AXSecureTextField", ""), el("812:0.2", "AXButton", "OK")];
    // Bytes that aren't text, to prove the image survives the trip unchanged.
    let image: Vec<u8> = (0..=255u8).chain([0, 10, 13, 255]).collect();
    fake.push_step(elements.clone(), cap(&image));
    fake.set_element_at(Some(elements[1].clone()));
    fake.set_focused(Some(elements[0].clone()));
    fake.set_user_active(true);
    fake.push_events(vec![HelperEvent::Pause, HelperEvent::Stop]);

    assert_eq!(remote.screens().await.unwrap(), screens);
    assert_eq!(remote.capture(None).await.unwrap(), cap(&image));
    assert_eq!(remote.capture(Some("Downloads")).await.unwrap(), cap(&image));
    assert_eq!(remote.elements().await.unwrap(), elements);
    assert_eq!(remote.element_at(Point { x: 12.0, y: 22.0 }).await.unwrap(), Some(elements[1].clone()));
    assert_eq!(remote.focused().await.unwrap(), Some(elements[0].clone()));
    assert!(remote.user_active_since(Instant::now()).await.unwrap());
    fake.set_user_active(false);
    assert!(!remote.user_active_since(Instant::now()).await.unwrap());
    assert_eq!(remote.events().await.unwrap(), vec![HelperEvent::Pause, HelperEvent::Stop]);
    assert_eq!(remote.events().await.unwrap(), vec![]);

    fake.set_element_at(None);
    fake.set_focused(None);
    assert_eq!(remote.element_at(Point { x: 1.0, y: 1.0 }).await.unwrap(), None);
    assert_eq!(remote.focused().await.unwrap(), None);

    let actions = vec![
        ComputerAction::Click { target: Target::Element(ElementId("812:0.2".into())), button: Button::Left, count: 1 },
        ComputerAction::Click { target: Target::Point(Point { x: 5.5, y: 6.25 }), button: Button::Right, count: 2 },
        ComputerAction::Drag { from: Point { x: 1.0, y: 2.0 }, to: Point { x: 3.0, y: 4.0 } },
        ComputerAction::Scroll { dir: Dir::Left, amount: 7, element: Some(ElementId("812:0.2".into())) },
        ComputerAction::Scroll { dir: Dir::Down, amount: 1, element: None },
        ComputerAction::Type { text: "héllo \"wörld\" 👋".into() },
        ComputerAction::Press { combo: "shift+tab".into() },
        ComputerAction::OpenApp { name: "Safari".into() },
    ];
    for a in &actions {
        remote.perform(a).await.unwrap();
    }
    assert_eq!(fake.performed(), actions);

    remote.bar(BarState::Working).await.unwrap();
    remote.bar(BarState::NeedsYou("This needs you: a password box.".into())).await.unwrap();
    remote.bar(BarState::Paused).await.unwrap();
    remote.bar(BarState::Hidden).await.unwrap();
    assert_eq!(
        fake.bar_states(),
        vec![
            BarState::Working,
            BarState::NeedsYou("This needs you: a password box.".into()),
            BarState::Paused,
            BarState::Hidden,
        ]
    );
}

#[tokio::test]
async fn helper_errors_come_back_unchanged() {
    let dir = short_dir();
    let path = dir.path().join("h.sock");
    let fake = Arc::new(FakeHelper::new());
    let _server = serve(fake.clone(), &path);
    let remote = RemoteHelper::new(&path);

    // Nothing queued: the fake's own Failed text must arrive word for word.
    assert_eq!(
        remote.capture(None).await,
        Err(HelperError::Failed("There is nothing on screen to look at.".into()))
    );
    for which in [Permission::Accessibility, Permission::ScreenRecording, Permission::InputMonitoring] {
        fake.fail_with_permission(which);
        assert_eq!(remote.elements().await, Err(HelperError::PermissionMissing { which }));
        assert_eq!(
            remote.perform(&ComputerAction::Press { combo: "enter".into() }).await,
            Err(HelperError::PermissionMissing { which })
        );
    }
    fake.clear_failure();
    assert_eq!(remote.events().await, Ok(vec![]));
}

#[tokio::test]
async fn settings_open_only_through_an_explicit_request() {
    let dir = short_dir();
    let path = dir.path().join("h.sock");
    let fake = Arc::new(FakeHelper::new());
    let _server = serve(fake, &path);
    let remote = RemoteHelper::new(&path);
    // The fake can't open anything; the request still makes the full trip.
    assert_eq!(
        remote.open_settings(Permission::Accessibility).await,
        Err(HelperError::Failed("I can't open System Settings from here.".into()))
    );
}

#[tokio::test]
async fn no_helper_running_is_unreachable() {
    let dir = short_dir();
    let missing = RemoteHelper::new(dir.path().join("none.sock"));
    assert_eq!(missing.screens().await, Err(HelperError::Unreachable));

    // A socket file left behind with nobody listening.
    let stale = dir.path().join("stale.sock");
    drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
    assert_eq!(RemoteHelper::new(&stale).events().await, Err(HelperError::Unreachable));
}

#[tokio::test]
async fn a_silent_helper_times_out() {
    let dir = short_dir();
    let path = dir.path().join("h.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let _server = tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            held.push(stream); // never answers, never closes
        }
    });
    let remote = RemoteHelper::new(&path).with_timeout(Duration::from_millis(200));
    let started = Instant::now();
    assert_eq!(
        remote.screens().await,
        Err(HelperError::Failed("The screen helper took too long to answer.".into()))
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn a_helper_that_hangs_up_is_unreachable_and_garbage_is_refused() {
    let dir = short_dir();
    let path = dir.path().join("h.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let _server = tokio::spawn(async move {
        let mut n = 0;
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            n += 1;
            if n == 1 {
                drop(stream); // hangs up without answering
            } else {
                let _ = stream.write_all(b"{\"kind\":\"nonsense\"}\n").await;
            }
        }
    });
    let remote = RemoteHelper::new(&path);
    assert_eq!(remote.screens().await, Err(HelperError::Unreachable));
    assert_eq!(
        remote.screens().await,
        Err(HelperError::Failed("The screen helper sent something I didn't understand.".into()))
    );
}

#[tokio::test]
async fn a_mismatched_answer_is_refused() {
    let dir = short_dir();
    let path = dir.path().join("h.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let _server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            // A valid answer, but for a different question.
            let _ = stream.write_all(b"{\"kind\":\"active\",\"value\":true}\n").await;
        }
    });
    assert_eq!(
        RemoteHelper::new(&path).elements().await,
        Err(HelperError::Failed("The screen helper sent something I didn't understand.".into()))
    );
}

async fn ask(stream: &mut BufReader<UnixStream>, line: &[u8]) -> String {
    stream.get_mut().write_all(line).await.unwrap();
    let mut out = String::new();
    stream.read_line(&mut out).await.unwrap();
    out
}

#[tokio::test]
async fn the_server_answers_a_bad_line_and_keeps_going() {
    let dir = short_dir();
    let path = dir.path().join("h.sock");
    let fake = Arc::new(FakeHelper::new());
    fake.set_user_active(true);
    let _server = serve(fake, &path);
    let mut conn = BufReader::new(UnixStream::connect(&path).await.unwrap());

    let bad: Response = serde_json::from_str(&ask(&mut conn, b"not json\n").await).unwrap();
    assert_eq!(
        bad,
        Response::Error(HelperError::Failed("The screen helper didn't understand that request.".into()))
    );
    let unknown: Response =
        serde_json::from_str(&ask(&mut conn, b"{\"op\":\"format_disk\"}\n").await).unwrap();
    assert!(matches!(unknown, Response::Error(HelperError::Failed(_))));
    let good: Response =
        serde_json::from_str(&ask(&mut conn, b"{\"op\":\"user_active_since\",\"window_ms\":50}\n").await)
            .unwrap();
    assert_eq!(good, Response::Active(true));
}

#[tokio::test]
async fn an_oversized_request_is_refused_and_the_connection_closed() {
    let dir = short_dir();
    let path = dir.path().join("h.sock");
    let fake = Arc::new(FakeHelper::new());
    let _server = serve(fake.clone(), &path);
    let mut conn = BufReader::new(UnixStream::connect(&path).await.unwrap());
    let text = "a".repeat(2 * 1024 * 1024);
    let line = serde_json::to_string(&Request::Perform { action: ComputerAction::Type { text } }).unwrap();
    // The server may hang up before reading everything; that's fine.
    let _ = conn.get_mut().write_all(line.as_bytes()).await;
    let _ = conn.get_mut().write_all(b"\n").await;
    let mut out = String::new();
    let _ = conn.read_line(&mut out).await;
    let answer: Response = serde_json::from_str(&out).unwrap();
    assert_eq!(answer, Response::Error(HelperError::Failed("That request was too big.".into())));
    let mut rest = String::new();
    assert_eq!(conn.read_line(&mut rest).await.unwrap_or(0), 0, "the connection is closed");
    assert!(fake.performed().is_empty(), "nothing was typed");
}

#[test]
fn the_wire_format_is_fixed() {
    // Other processes speak this format, so its shape is pinned here.
    let req = Request::Perform {
        action: ComputerAction::Click {
            target: Target::Point(Point { x: 1.0, y: 2.0 }),
            button: Button::Left,
            count: 2,
        },
    };
    assert_eq!(
        serde_json::to_string(&req).unwrap(),
        r#"{"op":"perform","action":{"kind":"click","target":{"point":{"x":1.0,"y":2.0}},"button":"left","count":2}}"#
    );
    assert_eq!(serde_json::to_string(&Request::Screens).unwrap(), r#"{"op":"screens"}"#);
    assert_eq!(
        serde_json::to_string(&Request::OpenSettings { which: Permission::ScreenRecording }).unwrap(),
        r#"{"op":"open_settings","which":"screen_recording"}"#
    );
    assert_eq!(
        serde_json::to_string(&Response::Error(HelperError::PermissionMissing {
            which: Permission::Accessibility
        }))
        .unwrap(),
        r#"{"kind":"error","value":{"error":"permission_missing","detail":{"which":"accessibility"}}}"#
    );
    assert_eq!(
        serde_json::to_string(&Request::Bar { state: BarState::NeedsYou("x".into()) }).unwrap(),
        r#"{"op":"bar","state":{"state":"needs_you","text":"x"}}"#
    );
}

#[test]
fn settings_urls_name_the_exact_privacy_pane() {
    assert_eq!(
        Permission::Accessibility.settings_url(),
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
    );
    assert_eq!(
        Permission::ScreenRecording.settings_url(),
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
    );
    assert_eq!(
        Permission::InputMonitoring.settings_url(),
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
    );
}
