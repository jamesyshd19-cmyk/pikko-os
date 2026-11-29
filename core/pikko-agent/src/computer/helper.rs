//! What the on-screen helper can do, and a scripted stand-in for tests.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::action::{ComputerAction, Element, Point, Rect};
use super::helper_protocol::{GARBLED, Request, Response, exchange};

/// A screen image. `scale` is pixels per point; a point `p` lands on pixel
/// `(p - origin) * scale`.
#[derive(Debug, Clone, PartialEq)]
pub struct Capture {
    pub png: Vec<u8>,
    pub origin: Point,
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Accessibility,
    ScreenRecording,
    InputMonitoring,
}

impl Permission {
    /// The System Settings pane for this permission. Opened only when the
    /// person asks; nothing opens it on its own.
    pub fn settings_url(&self) -> &'static str {
        match self {
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Self::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::InputMonitoring => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
            }
        }
    }

    /// What is missing and how to switch it on, in plain words.
    pub fn how_to_turn_on(&self) -> String {
        let (what, pane) = match self {
            Self::Accessibility => ("use the mouse and keyboard", "Accessibility"),
            Self::ScreenRecording => (
                "see the screen",
                "Screen & System Audio Recording (called Screen Recording on older Macs)",
            ),
            Self::InputMonitoring => ("notice when you use the mouse or keyboard", "Input Monitoring"),
        };
        format!(
            "Pikko can't {what} because a permission is switched off. To switch it on: \
             open System Settings, choose Privacy & Security, then {pane}, and turn on Pikko. \
             Then ask me again."
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub enum HelperError {
    #[error("Pikko needs a permission to control the screen.")]
    PermissionMissing { which: Permission },
    #[error("The screen helper isn't running.")]
    Unreachable,
    #[error("{0}")]
    Failed(String),
}

/// What the status bar shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "text", rename_all = "snake_case")]
pub enum BarState {
    Hidden,
    Working,
    Paused,
    NeedsYou(String),
}

/// Things the person did on the status bar or keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperEvent {
    Stop,
    Pause,
    Resume,
}

#[async_trait]
pub trait InputHelper: Send + Sync {
    async fn screens(&self) -> Result<Vec<Rect>, HelperError>;
    async fn capture(&self, window: Option<&str>) -> Result<Capture, HelperError>;
    /// The front window plus visible windows: every element that must be
    /// hidden (password boxes, never-show and notification windows) first and
    /// never cut, then at most 400 others (R8).
    async fn elements(&self) -> Result<Vec<Element>, HelperError>;
    async fn element_at(&self, p: Point) -> Result<Option<Element>, HelperError>;
    async fn focused(&self) -> Result<Option<Element>, HelperError>;
    async fn perform(&self, a: &ComputerAction) -> Result<(), HelperError>;
    async fn user_active_since(&self, t: Instant) -> Result<bool, HelperError>;
    async fn bar(&self, state: BarState) -> Result<(), HelperError>;
    /// Stop, pause and resume requests since the last call.
    async fn events(&self) -> Result<Vec<HelperEvent>, HelperError>;
    /// Opens the System Settings pane for `which`. Call this only when the
    /// person asked for it: nothing may open Settings or prompt on its own.
    async fn open_settings(&self, which: Permission) -> Result<(), HelperError> {
        let _ = which;
        Err(HelperError::Failed(CANT_OPEN_SETTINGS.into()))
    }
}

const CANT_OPEN_SETTINGS: &str = "I can't open System Settings from here.";
const SLOW: &str = "The screen helper took too long to answer.";

/// Talks to the helper process over its socket.
///
/// Each call opens its own connection, so a call that timed out never leaves
/// a half-read answer behind for the next one. A helper that isn't running
/// (no socket, or nobody listening) is `Unreachable`.
#[derive(Debug, Clone)]
pub struct RemoteHelper {
    path: std::path::PathBuf,
    timeout: std::time::Duration,
}

impl RemoteHelper {
    /// The default wait for one answer, connection included.
    pub const DEFAULT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into(), timeout: Self::DEFAULT_TIMEOUT }
    }

    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.timeout = timeout;
        self
    }

    async fn call(&self, req: &Request) -> Result<Response, HelperError> {
        tokio::time::timeout(self.timeout, exchange(&self.path, req))
            .await
            .unwrap_or_else(|_| Err(HelperError::Failed(SLOW.into())))
    }
}

fn unexpected() -> HelperError {
    HelperError::Failed(GARBLED.into())
}

#[async_trait]
impl InputHelper for RemoteHelper {
    async fn screens(&self) -> Result<Vec<Rect>, HelperError> {
        match self.call(&Request::Screens).await? {
            Response::Screens(s) => Ok(s),
            _ => Err(unexpected()),
        }
    }
    async fn capture(&self, window: Option<&str>) -> Result<Capture, HelperError> {
        let req = Request::Capture { window: window.map(str::to_string) };
        match self.call(&req).await? {
            Response::Capture(c) => c.into_capture().ok_or_else(unexpected),
            _ => Err(unexpected()),
        }
    }
    async fn elements(&self) -> Result<Vec<Element>, HelperError> {
        match self.call(&Request::Elements).await? {
            Response::Elements(e) => Ok(e),
            _ => Err(unexpected()),
        }
    }
    async fn element_at(&self, p: Point) -> Result<Option<Element>, HelperError> {
        match self.call(&Request::ElementAt { at: p }).await? {
            Response::Element(e) => Ok(e),
            _ => Err(unexpected()),
        }
    }
    async fn focused(&self) -> Result<Option<Element>, HelperError> {
        match self.call(&Request::Focused).await? {
            Response::Element(e) => Ok(e),
            _ => Err(unexpected()),
        }
    }
    async fn perform(&self, a: &ComputerAction) -> Result<(), HelperError> {
        match self.call(&Request::Perform { action: a.clone() }).await? {
            Response::Done => Ok(()),
            _ => Err(unexpected()),
        }
    }
    async fn user_active_since(&self, t: Instant) -> Result<bool, HelperError> {
        let window_ms = u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX);
        match self.call(&Request::UserActiveSince { window_ms }).await? {
            Response::Active(a) => Ok(a),
            _ => Err(unexpected()),
        }
    }
    async fn bar(&self, state: BarState) -> Result<(), HelperError> {
        match self.call(&Request::Bar { state }).await? {
            Response::Done => Ok(()),
            _ => Err(unexpected()),
        }
    }
    async fn events(&self) -> Result<Vec<HelperEvent>, HelperError> {
        match self.call(&Request::Events).await? {
            Response::Events(e) => Ok(e),
            _ => Err(unexpected()),
        }
    }
    async fn open_settings(&self, which: Permission) -> Result<(), HelperError> {
        match self.call(&Request::OpenSettings { which }).await? {
            Response::Done => Ok(()),
            _ => Err(unexpected()),
        }
    }
}

#[derive(Default)]
struct State {
    screens: Vec<Rect>,
    steps: VecDeque<(Vec<Element>, Capture)>,
    current: Option<(Vec<Element>, Capture)>,
    element_at: Option<Element>,
    element_in: Vec<(Rect, Option<Element>)>,
    events_on_activity_check: Option<Vec<HelperEvent>>,
    focused: Option<Element>,
    active: bool,
    events: VecDeque<Vec<HelperEvent>>,
    fail: Option<HelperError>,
    performed: Vec<ComputerAction>,
    bars: Vec<BarState>,
    captures: usize,
}

/// Scripted helper: nothing real is touched.
///
/// One step cursor serves `capture` and `elements`, so they always describe
/// the same moment. The cursor moves only when a test calls `advance`;
/// `perform` does not move it. Past the last step it stays.
///
/// `element_at` and `focused` are separate fixed values (`set_element_at`,
/// `set_focused`) that don't follow the cursor, so a test can change them
/// between a look and an action. `put_at` gives `element_at` a different
/// answer inside one area (the last area added wins).
#[derive(Default)]
pub struct FakeHelper {
    s: Mutex<State>,
}

impl FakeHelper {
    pub fn new() -> Self {
        Self::default()
    }
    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.s.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn set_screens(&self, screens: Vec<Rect>) {
        self.st().screens = screens;
    }
    /// Queues one step's element tree and image.
    pub fn push_step(&self, elements: Vec<Element>, capture: Capture) {
        let mut s = self.st();
        if s.current.is_none() {
            s.current = Some((elements, capture));
        } else {
            s.steps.push_back((elements, capture));
        }
    }
    /// Moves every read to the next queued step (the last step repeats).
    pub fn advance(&self) {
        let mut s = self.st();
        if let Some(next) = s.steps.pop_front() {
            s.current = Some(next);
        }
    }
    pub fn set_element_at(&self, e: Option<Element>) {
        self.st().element_at = e;
    }
    /// Makes `element_at` answer `e` for any point inside `area`.
    pub fn put_at(&self, area: Rect, e: Option<Element>) {
        self.st().element_in.push((area, e));
    }
    /// Queues these events the next time `user_active_since` is called, as if
    /// they arrived during that check.
    pub fn push_events_on_activity_check(&self, events: Vec<HelperEvent>) {
        self.st().events_on_activity_check = Some(events);
    }
    pub fn set_focused(&self, e: Option<Element>) {
        self.st().focused = e;
    }
    pub fn set_user_active(&self, active: bool) {
        self.st().active = active;
    }
    /// Queues the events returned by one `events` call.
    pub fn push_events(&self, events: Vec<HelperEvent>) {
        self.st().events.push_back(events);
    }
    /// Makes every call fail as if a permission were switched off.
    pub fn fail_with_permission(&self, which: Permission) {
        self.st().fail = Some(HelperError::PermissionMissing { which });
    }
    pub fn clear_failure(&self) {
        self.st().fail = None;
    }
    pub fn performed(&self) -> Vec<ComputerAction> {
        self.st().performed.clone()
    }
    pub fn bar_states(&self) -> Vec<BarState> {
        self.st().bars.clone()
    }
    /// How many times the screen was captured.
    pub fn captures(&self) -> usize {
        self.st().captures
    }
    fn check(&self) -> Result<(), HelperError> {
        match &self.st().fail {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl InputHelper for FakeHelper {
    async fn screens(&self) -> Result<Vec<Rect>, HelperError> {
        self.check()?;
        Ok(self.st().screens.clone())
    }
    async fn capture(&self, _window: Option<&str>) -> Result<Capture, HelperError> {
        self.check()?;
        let mut s = self.st();
        s.captures += 1;
        s.current
            .as_ref()
            .map(|(_, c)| c.clone())
            .ok_or_else(|| HelperError::Failed("There is nothing on screen to look at.".into()))
    }
    async fn elements(&self) -> Result<Vec<Element>, HelperError> {
        self.check()?;
        Ok(self.st().current.as_ref().map(|(e, _)| e.clone()).unwrap_or_default())
    }
    async fn element_at(&self, p: Point) -> Result<Option<Element>, HelperError> {
        self.check()?;
        let s = self.st();
        match s.element_in.iter().rev().find(|(area, _)| area.contains(p)) {
            Some((_, e)) => Ok(e.clone()),
            None => Ok(s.element_at.clone()),
        }
    }
    async fn focused(&self) -> Result<Option<Element>, HelperError> {
        self.check()?;
        Ok(self.st().focused.clone())
    }
    async fn perform(&self, a: &ComputerAction) -> Result<(), HelperError> {
        self.check()?;
        self.st().performed.push(a.clone());
        Ok(())
    }
    async fn user_active_since(&self, _t: Instant) -> Result<bool, HelperError> {
        self.check()?;
        let mut s = self.st();
        if let Some(events) = s.events_on_activity_check.take() {
            s.events.push_back(events);
        }
        Ok(s.active)
    }
    async fn bar(&self, state: BarState) -> Result<(), HelperError> {
        self.check()?;
        self.st().bars.push(state);
        Ok(())
    }
    async fn events(&self) -> Result<Vec<HelperEvent>, HelperError> {
        self.check()?;
        Ok(self.st().events.pop_front().unwrap_or_default())
    }
}
