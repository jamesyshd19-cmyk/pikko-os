//! The real helper on macOS. Each call checks the permission it needs first
//! and answers `PermissionMissing` without prompting; macOS calls run on
//! blocking threads.

pub mod ax;
pub mod input;
pub mod screen;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use pikko_agent::computer::{
    BarState, Capture, ComputerAction, Element, HelperError, HelperEvent, InputHelper, NeverShow,
    Permission, Point, Rect, Target,
};

use crate::logic::{
    EventQueue, Op, PermissionStatus, app_name_ok, centre, key_stroke, on_a_screen, type_chunks,
    was_active,
};

/// Reads the three privacy permissions. None of these calls prompts.
pub fn permissions() -> PermissionStatus {
    PermissionStatus {
        // SAFETY: AXIsProcessTrusted takes no arguments and only reads.
        accessibility: unsafe { objc2_application_services::AXIsProcessTrusted() },
        screen_recording: objc2_core_graphics::CGPreflightScreenCaptureAccess(),
        input_monitoring: objc2_core_graphics::CGPreflightListenEventAccess(),
    }
}

const NOT_FOUND: &str = "I can't find that on screen.";
const OFF_SCREEN: &str = "That spot isn't on any screen.";
const NOT_ON_SCREEN: &str = "That isn't something I do on screen.";

#[derive(Default)]
struct State {
    /// The last element list, so a click by id lands where it was seen.
    last: Vec<Element>,
    /// The window list as it was when the last picture was taken (I1).
    seen_at_capture: Vec<crate::walk::ListedWindow>,
    // Read by the session bar, which comes with Task 6.
    #[allow(dead_code)]
    bar: Option<BarState>,
    events: EventQueue,
}

pub struct MacHelper {
    never_show: NeverShow,
    state: Arc<Mutex<State>>,
    /// One action at a time, even from two connections.
    acting: tokio::sync::Mutex<()>,
}

fn blocking_failed() -> HelperError {
    HelperError::Failed("The screen helper hit a problem.".into())
}

async fn off_thread<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, HelperError> + Send + 'static,
) -> Result<T, HelperError> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|_| Err(blocking_failed()))
}

fn screen_rects() -> Vec<Rect> {
    screen::displays().into_iter().map(|d| d.bounds).collect()
}

impl MacHelper {
    pub fn new(never_show: NeverShow) -> Self {
        Self { never_show, state: Arc::default(), acting: tokio::sync::Mutex::new(()) }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn check(op: Op) -> Result<(), HelperError> {
        permissions().check(op)
    }

    /// Where a click aimed at `target` lands.
    fn point_for(&self, target: &Target) -> Result<Point, HelperError> {
        match target {
            Target::Point(p) => Ok(*p),
            Target::Element(id) => self
                .st()
                .last
                .iter()
                .find(|e| &e.id == id)
                .map(|e| centre(&e.frame))
                .ok_or_else(|| HelperError::Failed(NOT_FOUND.into())),
        }
    }
}

fn require_on_screen(points: &[Point]) -> Result<(), HelperError> {
    let screens = screen_rects();
    if points.iter().all(|p| on_a_screen(*p, &screens)) {
        Ok(())
    } else {
        Err(HelperError::Failed(OFF_SCREEN.into()))
    }
}

fn open_app(name: &str) -> Result<(), HelperError> {
    if !app_name_ok(name) {
        return Err(HelperError::Failed("That isn't an app name I can open.".into()));
    }
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-a")
        .arg(name.trim())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match status {
        Ok(s) if s.success() => Ok(()),
        _ => Err(HelperError::Failed(format!("I couldn't find an app called \"{}\".", name.trim()))),
    }
}

#[async_trait]
impl InputHelper for MacHelper {
    async fn screens(&self) -> Result<Vec<Rect>, HelperError> {
        Self::check(Op::Screens)?;
        off_thread(|| Ok(screen_rects())).await
    }

    async fn capture(&self, window: Option<&str>) -> Result<Capture, HelperError> {
        // Checked first: without the permission, ScreenCaptureKit would ask the person.
        Self::check(Op::Capture)?;
        let window = window.map(str::to_string);
        // The window list just before and just after the picture, so the
        // next element list accounts for every window the picture can show.
        let (seen, capture) = off_thread(move || {
            let mut seen = ax::on_screen_windows();
            let capture = screen::capture(window.as_deref());
            seen.extend(ax::on_screen_windows());
            Ok((seen, capture))
        })
        .await?;
        self.st().seen_at_capture = seen;
        capture
    }

    async fn elements(&self) -> Result<Vec<Element>, HelperError> {
        Self::check(Op::ReadElements)?;
        let never_show = self.never_show.clone();
        let seen = self.st().seen_at_capture.clone();
        let list = off_thread(move || ax::elements(&never_show, &screen_rects(), &seen)).await?;
        self.st().last = list.clone();
        Ok(list)
    }

    async fn element_at(&self, p: Point) -> Result<Option<Element>, HelperError> {
        Self::check(Op::ReadElements)?;
        let never_show = self.never_show.clone();
        off_thread(move || ax::element_at(p, &never_show)).await
    }

    async fn focused(&self) -> Result<Option<Element>, HelperError> {
        Self::check(Op::ReadElements)?;
        let never_show = self.never_show.clone();
        off_thread(move || ax::focused(&never_show)).await
    }

    async fn perform(&self, a: &ComputerAction) -> Result<(), HelperError> {
        let _one_at_a_time = self.acting.lock().await;
        // After Stop, nothing more happens until the daemon has collected it.
        if self.st().events.stop_pending() {
            return Err(input::stopped());
        }
        if let ComputerAction::OpenApp { name } = a {
            Self::check(Op::OpenApp)?;
            let name = name.clone();
            return off_thread(move || open_app(&name)).await;
        }
        if matches!(a, ComputerAction::Look { .. }) {
            return Ok(());
        }
        Self::check(Op::Input)?;
        let plan = match a {
            ComputerAction::Click { target, button, count } => {
                let p = self.point_for(target)?;
                require_on_screen(&[p])?;
                input::Plan::Click { at: p, button: *button, count: *count }
            }
            ComputerAction::Drag { from, to } => {
                require_on_screen(&[*from, *to])?;
                input::Plan::Drag { from: *from, to: *to }
            }
            ComputerAction::Scroll { dir, amount, element } => {
                let at = match element {
                    Some(id) => Some(self.point_for(&Target::Element(id.clone()))?),
                    None => None,
                };
                if let Some(p) = at {
                    require_on_screen(&[p])?;
                }
                input::Plan::Scroll { at, dir: *dir, amount: *amount }
            }
            ComputerAction::Type { text } => input::Plan::Type(type_chunks(text)?),
            ComputerAction::Press { combo } => input::Plan::Press(
                key_stroke(combo).ok_or_else(|| HelperError::Failed("I can't press that key.".into()))?,
            ),
            _ => return Err(HelperError::Failed(NOT_ON_SCREEN.into())),
        };
        let state = self.state.clone();
        off_thread(move || {
            let stop = || state.lock().unwrap_or_else(|e| e.into_inner()).events.stop_pending();
            input::run(&plan, &stop)
        })
        .await
    }

    async fn user_active_since(&self, t: Instant) -> Result<bool, HelperError> {
        Self::check(Op::UserActivity)?;
        Ok(was_active(input::seconds_since_hardware_input(), t.elapsed().as_secs_f64()))
    }

    async fn bar(&self, state: BarState) -> Result<(), HelperError> {
        Self::check(Op::Bar)?;
        // Shown on screen by the session bar (Task 6); kept here until then.
        self.st().bar = Some(state);
        Ok(())
    }

    async fn events(&self) -> Result<Vec<HelperEvent>, HelperError> {
        Self::check(Op::Events)?;
        Ok(self.st().events.drain())
    }

    async fn open_settings(&self, which: Permission) -> Result<(), HelperError> {
        Self::check(Op::OpenSettings)?;
        // Only ever reached through an explicit request from the daemon.
        let ok = std::process::Command::new("/usr/bin/open")
            .arg(which.settings_url())
            .status()
            .is_ok_and(|s| s.success());
        if ok { Ok(()) } else { Err(HelperError::Failed("I couldn't open System Settings.".into())) }
    }
}
