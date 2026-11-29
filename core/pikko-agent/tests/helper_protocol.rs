//! The helper protocol, end to end. agentd starts the helper as its own
//! child and talks over a socket pair; here RemoteHelper talks to an
//! in-process server backed by FakeHelper, or to small stand-in children.
//! Nothing real is touched.

use std::os::unix::net::UnixStream as StdStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pikko_agent::computer::{
    BarState, Button, Capture, ChildLauncher, ComputerAction, Dir, Element, ElementId, FakeHelper,
    HelperError, HelperEvent, InputHelper, Launch, Permission, Point, Rect, RemoteHelper, Request,
    Response, Target, serve_connection,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// Serves `stream` from FakeHelper on the current runtime.
fn serve_in_process(fake: Arc<FakeHelper>, stream: StdStream) {
    tokio::runtime::Handle::current().spawn(async move {
        stream.set_nonblocking(true).unwrap();
        let stream = UnixStream::from_std(stream).unwrap();
        serve_connection(&*fake, stream).await;
    });
}

/// A "child" that is FakeHelper running in this process.
struct InProcess {
    fake: Arc<FakeHelper>,
    launches: AtomicUsize,
}

impl Launch for InProcess {
    fn launch(&self) -> std::io::Result<(StdStream, Option<std::process::Child>)> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        let (ours, theirs) = StdStream::pair()?;
        serve_in_process(self.fake.clone(), theirs);
        Ok((ours, None))
    }
}

fn in_process(fake: Arc<FakeHelper>) -> (RemoteHelper, Arc<InProcess>) {
    let launcher = Arc::new(InProcess { fake, launches: AtomicUsize::new(0) });
    (RemoteHelper::new(Box::new(ArcLaunch(launcher.clone()))), launcher)
}

struct ArcLaunch<T>(Arc<T>);
impl<T: Launch> Launch for ArcLaunch<T> {
    fn launch(&self) -> std::io::Result<(StdStream, Option<std::process::Child>)> {
        self.0.launch()
    }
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

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[tokio::test]
async fn every_method_round_trips() {
    let fake = Arc::new(FakeHelper::new());
    let (remote, launcher) = in_process(fake.clone());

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
    // All of that went over one pair: the helper was started once.
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn helper_errors_come_back_unchanged_and_keep_the_helper() {
    let fake = Arc::new(FakeHelper::new());
    let (remote, launcher) = in_process(fake.clone());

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
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1, "an error answer is not a broken helper");
}

#[tokio::test]
async fn settings_open_only_through_an_explicit_request() {
    let (remote, _) = in_process(Arc::new(FakeHelper::new()));
    // The fake can't open anything; the request still makes the full trip.
    assert_eq!(
        remote.open_settings(Permission::Accessibility).await,
        Err(HelperError::Failed("I can't open System Settings from here.".into()))
    );
}

#[tokio::test]
async fn a_helper_that_cant_start_is_unreachable() {
    let dir = tempfile::tempdir().unwrap();
    let remote = RemoteHelper::new(Box::new(ChildLauncher::new(dir.path().join("no-such-helper"))));
    assert_eq!(remote.screens().await, Err(HelperError::Unreachable));
    assert_eq!(remote.events().await, Err(HelperError::Unreachable), "tries again, still unreachable");
}

#[test]
fn the_helper_is_looked_for_beside_this_program() {
    let launcher = ChildLauncher::beside_this_program().unwrap();
    let want = std::env::current_exe().unwrap().parent().unwrap().join("pikko-input-helper");
    assert_eq!(launcher.program(), want.as_path());
    assert_eq!(launcher.args(), ["--fd", "3"]);
}

#[tokio::test]
async fn the_child_gets_its_end_of_the_pair_as_fd_3() {
    // A stand-in child that answers one request on fd 3, then exits.
    let script = r#"read line <&3; printf '{"kind":"active","value":true}\n' >&3"#;
    let launcher = ChildLauncher::new("/bin/sh").with_args(["-c", script]);
    let remote = RemoteHelper::new(Box::new(launcher));
    assert_eq!(remote.user_active_since(Instant::now()).await, Ok(true));
}

/// First launch: a real child that holds its end and never answers. Later
/// launches: FakeHelper in process.
struct SilentThenFake {
    fake: Arc<FakeHelper>,
    launches: AtomicUsize,
    silent_pid: Mutex<Option<u32>>,
    held: Mutex<Vec<StdStream>>,
}

impl Launch for SilentThenFake {
    fn launch(&self) -> std::io::Result<(StdStream, Option<std::process::Child>)> {
        let n = self.launches.fetch_add(1, Ordering::SeqCst);
        let (ours, theirs) = StdStream::pair()?;
        if n == 0 {
            let child = std::process::Command::new("/bin/sleep").arg("30").spawn()?;
            *self.silent_pid.lock().unwrap() = Some(child.id());
            self.held.lock().unwrap().push(theirs); // open but silent
            Ok((ours, Some(child)))
        } else {
            serve_in_process(self.fake.clone(), theirs);
            Ok((ours, None))
        }
    }
}

#[tokio::test]
async fn a_silent_helper_times_out_is_killed_and_replaced() {
    let fake = Arc::new(FakeHelper::new());
    fake.set_screens(vec![Rect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 }]);
    let launcher = Arc::new(SilentThenFake {
        fake,
        launches: AtomicUsize::new(0),
        silent_pid: Mutex::new(None),
        held: Mutex::new(Vec::new()),
    });
    let remote = RemoteHelper::new(Box::new(ArcLaunch(launcher.clone())))
        .with_timeout(Duration::from_millis(200));

    let started = Instant::now();
    assert_eq!(
        remote.screens().await,
        Err(HelperError::Failed("The screen helper took too long to answer.".into()))
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    let pid = launcher.silent_pid.lock().unwrap().expect("the silent child was started");
    assert!(!alive(pid), "the silent helper was killed");

    // The next call starts a fresh helper; nothing is retried by itself.
    assert_eq!(remote.screens().await.unwrap().len(), 1);
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}

/// Each launch hands out a pair whose far end does `what`.
struct Scripted {
    launches: AtomicUsize,
    what: fn(usize, StdStream),
}

impl Launch for Scripted {
    fn launch(&self) -> std::io::Result<(StdStream, Option<std::process::Child>)> {
        let n = self.launches.fetch_add(1, Ordering::SeqCst);
        let (ours, theirs) = StdStream::pair()?;
        let what = self.what;
        std::thread::spawn(move || what(n, theirs));
        Ok((ours, None))
    }
}

fn answer_each_request_with(mut s: StdStream, line: &[u8]) {
    use std::io::{BufRead, Write};
    let mut r = std::io::BufReader::new(s.try_clone().unwrap());
    let mut req = String::new();
    while r.read_line(&mut req).unwrap_or(0) > 0 {
        let _ = s.write_all(line);
        req.clear();
    }
}

#[tokio::test]
async fn a_helper_that_hangs_up_is_unreachable_then_replaced() {
    let launcher = Arc::new(Scripted {
        launches: AtomicUsize::new(0),
        what: |n, s| {
            if n == 0 {
                drop(s); // hangs up without answering
            } else {
                answer_each_request_with(s, b"{\"kind\":\"events\",\"value\":[]}\n");
            }
        },
    });
    let remote = RemoteHelper::new(Box::new(ArcLaunch(launcher.clone())));
    assert_eq!(remote.events().await, Err(HelperError::Unreachable));
    assert_eq!(remote.events().await, Ok(vec![]));
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn garbage_or_mismatched_answers_are_refused_and_the_helper_replaced() {
    let launcher = Arc::new(Scripted {
        launches: AtomicUsize::new(0),
        what: |n, s| match n {
            0 => answer_each_request_with(s, b"{\"kind\":\"nonsense\"}\n"),
            // A valid answer, but for a different question.
            1 => answer_each_request_with(s, b"{\"kind\":\"active\",\"value\":true}\n"),
            _ => answer_each_request_with(s, b"{\"kind\":\"events\",\"value\":[\"stop\"]}\n"),
        },
    });
    let remote = RemoteHelper::new(Box::new(ArcLaunch(launcher.clone())));
    let garbled = HelperError::Failed("The screen helper sent something I didn't understand.".into());
    assert_eq!(remote.events().await, Err(garbled.clone()));
    assert_eq!(remote.elements().await, Err(garbled));
    assert_eq!(remote.events().await, Ok(vec![HelperEvent::Stop]));
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
}

async fn ask(stream: &mut BufReader<UnixStream>, line: &[u8]) -> String {
    stream.get_mut().write_all(line).await.unwrap();
    let mut out = String::new();
    stream.read_line(&mut out).await.unwrap();
    out
}

fn pair_with_server(fake: Arc<FakeHelper>) -> BufReader<UnixStream> {
    let (ours, theirs) = StdStream::pair().unwrap();
    serve_in_process(fake, theirs);
    ours.set_nonblocking(true).unwrap();
    BufReader::new(UnixStream::from_std(ours).unwrap())
}

#[tokio::test]
async fn the_server_answers_a_bad_line_and_keeps_going() {
    let fake = Arc::new(FakeHelper::new());
    fake.set_user_active(true);
    let mut conn = pair_with_server(fake);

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
    let fake = Arc::new(FakeHelper::new());
    let mut conn = pair_with_server(fake.clone());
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

#[test]
fn permission_steps_name_agentd_and_explain_the_terminal() {
    for p in [Permission::Accessibility, Permission::ScreenRecording] {
        let steps = p.how_to_turn_on();
        assert!(steps.contains("turn on agentd (the Pikko service)"), "{steps}");
        assert!(steps.contains("terminal"), "{steps}");
    }
}
