//! One computer-control job: look, decide, check, act, until done or stopped.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use super::action::{Button, ComputerAction, Dir, Element, Point, Rect, Target, parse_action};
use super::helper::{BarState, HelperError, HelperEvent, InputHelper};
use super::redact::{NOTIFICATION_CENTER, redact};
use super::rules::{NeverShow, Verdict, judge};
use crate::model::ModelError;

/// Picks the next on-screen action. Returns the wire tool name and its arguments.
#[async_trait]
pub trait VisionModel: Send + Sync {
    async fn next_action(
        &self,
        goal: &str,
        screenshot_png: &[u8],
        outline: &str,
        history: &[String],
    ) -> Result<(String, Value), ModelError>;
}

/// The time source, so tests can move time forward.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Asked before every model call; false ends the session at the spending cap.
pub trait Budget: Send + Sync {
    fn before_model_call(&self) -> bool;
}

/// No spending cap.
pub struct NoBudget;

impl Budget for NoBudget {
    fn before_model_call(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_steps: u32,
    pub max_time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_steps: 40, max_time: Duration::from_secs(10 * 60) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Steps,
    Time,
    Spending,
}

pub struct SessionDeps {
    pub helper: Arc<dyn InputHelper>,
    pub model: Arc<dyn VisionModel>,
    pub never_show: NeverShow,
    pub limits: Limits,
    pub clock: Arc<dyn Clock>,
    pub budget: Arc<dyn Budget>,
}

impl SessionDeps {
    pub fn new(helper: Arc<dyn InputHelper>, model: Arc<dyn VisionModel>) -> Self {
        Self {
            helper,
            model,
            never_show: NeverShow::default(),
            limits: Limits::default(),
            clock: Arc::new(SystemClock),
            budget: Arc::new(NoBudget),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionState {
    Running,
    Paused { why: String },
    WaitingApproval { id: u64, preview: String },
    HandedOver { reason: String },
    Done { summary: String },
    GaveUp { reason: String },
    Stopped,
    LimitReached { which: Limit },
}

/// What one step did, in words. Never holds a picture.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepLog {
    pub number: u32,
    pub text: String,
}

struct Pending {
    action: ComputerAction,
    preview: String,
    /// Earlier questions about this same action that already got a yes.
    agreed: Vec<String>,
}

pub struct Session {
    goal: String,
    started: Instant,
    steps: Vec<StepLog>,
    state: SessionState,
    next_id: u64,
    /// An action waiting for a yes (None while waiting to start).
    pending: Option<Pending>,
    /// An action the person said yes to, done on the next step.
    approved: Option<Pending>,
    /// When the last step ended; user input after it pauses the session.
    /// None right after a yes or a resume, since that input was the person's own.
    since: Option<Instant>,
    /// True from the first running step; `started` is set then.
    begun: bool,
    /// Model calls so far (the step count the limit applies to).
    decisions: u32,
    /// The window the model asked to look at, if any.
    window: Option<String>,
    /// What the bar was last told to show.
    bar: Option<BarState>,
    limit_note: String,
}

impl Session {
    /// A new session waits for a yes before it looks at anything.
    pub fn new(goal: impl Into<String>) -> Self {
        let goal = goal.into();
        // Nothing is looked at before the yes, so the question can only show the goal.
        let preview = start_preview(&goal);
        Self {
            goal,
            started: Instant::now(),
            steps: Vec::new(),
            state: SessionState::WaitingApproval { id: 1, preview },
            next_id: 2,
            pending: None,
            approved: None,
            since: None,
            begun: false,
            decisions: 0,
            window: None,
            bar: None,
            limit_note: String::new(),
        }
    }

    pub fn goal(&self) -> &str {
        &self.goal
    }
    pub fn started(&self) -> Instant {
        self.started
    }
    pub fn steps(&self) -> &[StepLog] {
        &self.steps
    }
    pub fn state(&self) -> &SessionState {
        &self.state
    }

    /// Says yes to the question with this id. Any other id does nothing.
    pub fn approve(&mut self, id: u64) {
        if !matches!(&self.state, SessionState::WaitingApproval { id: waiting, .. } if *waiting == id) {
            return;
        }
        self.approved = self.pending.take();
        self.state = SessionState::Running;
        self.since = None;
    }

    /// Ends the session. Nothing more is done on screen after this.
    pub fn stop(&mut self) {
        if !self.is_over() {
            self.state = SessionState::Stopped;
        }
        self.pending = None;
        self.approved = None;
    }

    /// Carries on after a pause or a hand-over. It looks again before acting.
    pub fn resume(&mut self) {
        if matches!(self.state, SessionState::Paused { .. } | SessionState::HandedOver { .. }) {
            self.state = SessionState::Running;
            self.since = None;
        }
    }

    fn is_over(&self) -> bool {
        matches!(
            self.state,
            SessionState::Done { .. }
                | SessionState::GaveUp { .. }
                | SessionState::Stopped
                | SessionState::LimitReached { .. }
        )
    }

    /// Where the session is, in plain words, including how far it got.
    pub fn report(&self) -> String {
        let far = match self.steps.last() {
            Some(last) => format!(" I took {} steps. The last one: {}", self.decisions, last.text),
            None => " I hadn't done anything yet.".to_string(),
        };
        match &self.state {
            SessionState::Running => "I'm working on it.".into(),
            SessionState::Paused { why } => format!("{why} Press Resume to carry on."),
            SessionState::WaitingApproval { preview, .. } => format!("Is this OK? {preview}"),
            SessionState::HandedOver { reason } => format!("{reason} Press Resume when you're done."),
            SessionState::Done { summary } => summary.clone(),
            SessionState::GaveUp { reason } => format!("{reason}{far}"),
            SessionState::Stopped => format!("Stopped. I won't do anything more.{far}"),
            SessionState::LimitReached { .. } => format!("{}{far}", self.limit_note),
        }
    }

    /// Runs one look-decide-check-act round and returns the new state.
    ///
    /// Only a running session looks or acts. Every action the model picks is
    /// treated as coming after untrusted screen content: risky clicks always ask.
    pub async fn step(&mut self, deps: &SessionDeps) -> SessionState {
        if let Err(e) = self.run(deps).await {
            let reason = match e {
                HelperError::PermissionMissing { which } => which.how_to_turn_on(),
                other => other.to_string(),
            };
            self.end(SessionState::GaveUp { reason });
        }
        self.show_bar(deps).await;
        self.state.clone()
    }

    async fn run(&mut self, deps: &SessionDeps) -> Result<(), HelperError> {
        if self.is_over() {
            return Ok(());
        }
        self.drain_events(deps).await?;
        if self.state != SessionState::Running {
            return Ok(());
        }
        let now = deps.clock.now();
        if !self.begun {
            // The clock starts at the yes, not while the question was open.
            self.begun = true;
            self.started = now;
        }
        if let Some(t) = self.since
            && deps.helper.user_active_since(t).await?
        {
            self.pause(MOUSE_MOVED);
            return Ok(());
        }

        if let Some(yes) = self.approved.take() {
            let elements = deps.helper.elements().await?;
            let mut agreed = yes.agreed;
            agreed.push(yes.preview);
            self.check_and_act(deps, yes.action, &elements, &agreed, now).await?;
            self.since = Some(deps.clock.now());
            return Ok(());
        }

        if self.decisions >= deps.limits.max_steps {
            let n = deps.limits.max_steps;
            return self.limit(Limit::Steps, format!("I stopped after {n} steps, the most I take for one job."));
        }
        if now.duration_since(self.started) >= deps.limits.max_time {
            let mins = deps.limits.max_time.as_secs() / 60;
            return self.limit(
                Limit::Time,
                format!("I stopped because I'd been at it for {mins} minutes, the longest I take for one job."),
            );
        }
        if !deps.budget.before_model_call() {
            return self.limit(Limit::Spending, SPENT.into());
        }

        // Look. The picture stays in memory and is dropped at the end of the step.
        let capture = deps.helper.capture(self.window.as_deref()).await?;
        let elements = deps.helper.elements().await?;
        // Redaction gets every element; only the outline is capped.
        let png = redact(&capture, &elements, &deps.never_show);
        drop(capture);
        if png.is_empty() {
            self.end(SessionState::GaveUp { reason: CANT_HIDE.into() });
            return Ok(());
        }
        let outline = outline(&elements, &deps.never_show);
        let history: Vec<String> = self.steps.iter().map(|s| s.text.clone()).collect();

        // Decide.
        self.decisions += 1;
        let reply = deps.model.next_action(&self.goal, &png, &outline, &history).await;
        drop(png);
        let (name, args) = match reply {
            Ok(r) => r,
            Err(ModelError::CapReached) => return self.limit(Limit::Spending, SPENT.into()),
            Err(e) => {
                self.end(SessionState::GaveUp { reason: e.to_string() });
                return Ok(());
            }
        };
        match parse_action(&name, &args) {
            Ok(action) => self.check_and_act(deps, action, &elements, &[], now).await?,
            Err(reason) => self.log(format!("Skipped: {reason}")),
        }
        self.since = Some(deps.clock.now());
        Ok(())
    }

    /// Checks one action against the screen as it is now, then does it, asks,
    /// hands over or skips. `approved` holds every question about this action
    /// the person said yes to; any other question is still asked first.
    async fn check_and_act(
        &mut self,
        deps: &SessionDeps,
        action: ComputerAction,
        elements: &[Element],
        approved: &[String],
        step_start: Instant,
    ) -> Result<(), HelperError> {
        match &action {
            ComputerAction::Done { summary } => {
                self.log(format!("Finished: {summary}"));
                self.end(SessionState::Done { summary: summary.clone() });
                return Ok(());
            }
            ComputerAction::GiveUp { reason } => {
                self.log(format!("Gave up: {reason}"));
                self.end(SessionState::GaveUp { reason: reason.clone() });
                return Ok(());
            }
            ComputerAction::AskUser { question } => {
                self.log(format!("Asked you: {question}"));
                self.state = SessionState::Paused { why: question.clone() };
                return Ok(());
            }
            ComputerAction::Look { window } => {
                self.window = window.clone();
                self.log("Looked at the screen again.".into());
                return Ok(());
            }
            _ => {}
        }

        let h = &deps.helper;
        let mut target: Option<Element> = None;
        // Each of these is judged as the focused element; the strictest answer wins.
        let mut focused: Vec<Option<Element>> = vec![None];
        // Extra answers that join the fold (unknown focus, the drop point of a drag).
        let mut extra: Vec<Verdict> = Vec::new();
        match &action {
            ComputerAction::Click { target: Target::Point(p), .. } => {
                target = h.element_at(*p).await?;
            }
            ComputerAction::Click { target: Target::Element(id), .. } => {
                if let Some(meant) = elements.iter().find(|e| &e.id == id) {
                    // Hit-test right before clicking: if something else is there now, look again.
                    let there = h.element_at(centre(&meant.frame)).await?;
                    if there.as_ref().map(|e| &e.id) != Some(id) {
                        self.log(MOVED.into());
                        return Ok(());
                    }
                    target = there;
                }
            }
            ComputerAction::Scroll { element: Some(id), .. } => {
                target = elements.iter().find(|e| &e.id == id).cloned();
            }
            ComputerAction::Drag { from, to } => {
                // Both ends are judged like click targets: pressing down on an unknown
                // spot, or letting go on one that deletes or sends, asks first.
                let screens = h.screens().await?;
                target = h.element_at(*from).await?;
                extra.push(judge_spot(*from, target.as_ref(), &screens, &deps.never_show, false));
                let drop = h.element_at(*to).await?;
                extra.push(judge_spot(*to, drop.as_ref(), &screens, &deps.never_show, true));
            }
            ComputerAction::Type { .. } => {
                // Focus can jump to a password box while the model thinks.
                let now_focused = h.focused().await?;
                if now_focused.is_none() {
                    extra.push(Verdict::AskFirst { preview: UNKNOWN_FIELD.into() });
                }
                focused = vec![now_focused];
            }
            ComputerAction::Press { combo } => {
                let now_focused = h.focused().await?;
                let is_button = now_focused.as_ref().is_some_and(is_button);
                // Enter presses the window's default button even when another button
                // has focus; space presses the focused button.
                let add_default = combo == "enter" || (combo == "space" && !is_button);
                if add_default {
                    // Read the screen again: a dialog may have opened while the model thought.
                    let live = h.elements().await?;
                    let defaults = default_buttons(&live, now_focused.as_ref());
                    // A default button that couldn't be read could be anything (O2).
                    let unknown = default_unknown(&live, now_focused.as_ref());
                    if unknown || (now_focused.is_none() && defaults.is_empty()) {
                        extra.push(Verdict::AskFirst {
                            preview: format!("I can't tell what pressing {combo} will do."),
                        });
                    }
                    focused.extend(defaults.into_iter().map(Some));
                }
                focused.push(now_focused);
            }
            _ => {}
        }

        let screens = h.screens().await?;
        let verdict = focused
            .iter()
            .map(|f| judge(&action, target.as_ref(), f.as_ref(), &screens, &deps.never_show))
            .chain(extra)
            // Questions already answered yes are set aside; every other one is asked.
            .filter(|v| !matches!(v, Verdict::AskFirst { preview } if approved.contains(preview)))
            .fold(Verdict::Allow, |worst, v| if rank(&v) > rank(&worst) { v } else { worst });

        match verdict {
            Verdict::Allow => {}
            Verdict::AskFirst { preview } => {
                let id = self.next_id;
                self.next_id += 1;
                self.log(format!("Asked you first: {preview}"));
                self.pending = Some(Pending { action, preview: preview.clone(), agreed: approved.to_vec() });
                self.state = SessionState::WaitingApproval { id, preview };
                return Ok(());
            }
            Verdict::HandOver { reason } => {
                self.log(reason.clone());
                self.state = SessionState::HandedOver { reason };
                return Ok(());
            }
            Verdict::Reject { reason } => {
                self.log(format!("Skipped: {reason}"));
                return Ok(());
            }
        }

        // Last checks. Stop and Pause are read last, right before acting, so one
        // that arrives during the other checks is never missed.
        if h.user_active_since(step_start).await? {
            self.pause(MOUSE_MOVED);
            return Ok(());
        }
        self.drain_events(deps).await?;
        if self.state != SessionState::Running {
            return Ok(());
        }
        h.perform(&action).await?;
        // For typing, the log names the field it went into (never the text).
        let about = match &action {
            ComputerAction::Type { .. } => focused.first().cloned().flatten(),
            _ => target,
        };
        let mut text = describe(&action, about.as_ref());
        if !approved.is_empty() {
            text = format!("You said yes, so: {text}");
        }
        self.log(text);
        Ok(())
    }

    /// Handles Stop, Pause and Resume from the bar or keyboard.
    async fn drain_events(&mut self, deps: &SessionDeps) -> Result<(), HelperError> {
        let events = deps.helper.events().await?;
        if events.contains(&HelperEvent::Stop) {
            self.stop();
            return Ok(());
        }
        match self.state {
            SessionState::Running if events.contains(&HelperEvent::Pause) => self.pause(PAUSED_BY_YOU),
            SessionState::Paused { .. } | SessionState::HandedOver { .. }
                if events.contains(&HelperEvent::Resume) =>
            {
                self.resume()
            }
            _ => {}
        }
        Ok(())
    }

    fn pause(&mut self, why: &str) {
        self.state = SessionState::Paused { why: why.into() };
        self.approved = None;
    }

    fn end(&mut self, state: SessionState) {
        self.state = state;
        self.pending = None;
        self.approved = None;
    }

    /// Ends the session at a limit. Returns Ok so callers can `return` it.
    fn limit(&mut self, which: Limit, note: String) -> Result<(), HelperError> {
        self.limit_note = note;
        self.end(SessionState::LimitReached { which });
        Ok(())
    }

    fn log(&mut self, text: String) {
        self.steps.push(StepLog { number: self.decisions, text });
    }

    async fn show_bar(&mut self, deps: &SessionDeps) {
        if !self.begun {
            return; // The bar appears only once the person has said yes.
        }
        let want = match &self.state {
            SessionState::Running => BarState::Working,
            SessionState::Paused { .. } => BarState::Paused,
            SessionState::WaitingApproval { preview, .. } => BarState::NeedsYou(preview.clone()),
            SessionState::HandedOver { reason } => BarState::NeedsYou(reason.clone()),
            _ => BarState::Hidden,
        };
        if self.bar.as_ref() != Some(&want) {
            // The bar is best effort; a failure shows up on the next helper call.
            let _ = deps.helper.bar(want.clone()).await;
            self.bar = Some(want);
        }
    }
}

const OUTLINE_CAP: usize = 400;
const MOUSE_MOVED: &str = "You moved the mouse, so I paused.";
const PAUSED_BY_YOU: &str = "You paused me.";
const MOVED: &str = "What I meant to click moved, so I looked again.";
const CANT_HIDE: &str = "I couldn't hide private parts of the screen, so I stopped.";
const START_NOTE: &str =
    "I'll look at your screen, then work towards this step by step. You can stop me any time.";
const UNKNOWN_FIELD: &str = "I can't tell where this will be typed.";
static DROP_DELETES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:trash|bin)\b").expect("fixed pattern"));
const SPENT: &str = "I stopped because you've reached your spending limit for cloud AI.";

/// How strict a verdict is. A hand-over beats a skip: stopping for the person
/// is the safer answer.
fn rank(v: &Verdict) -> u8 {
    match v {
        Verdict::Allow => 0,
        Verdict::AskFirst { .. } => 1,
        Verdict::Reject { .. } => 2,
        Verdict::HandOver { .. } => 3,
    }
}

/// Judges one end of a drag as if it were a click there. Letting go on the
/// Trash (or Bin) deletes, so a drop there asks first too.
fn judge_spot(at: Point, el: Option<&Element>, screens: &[Rect], never_show: &NeverShow, drop: bool) -> Verdict {
    let as_click = ComputerAction::Click { target: Target::Point(at), button: Button::Left, count: 1 };
    let named = el.filter(|e| !e.name.is_empty());
    let ask = |e: &Element| {
        let preview = if drop { format!("Drop onto \"{}\"", e.name) } else { format!("Drag \"{}\"", e.name) };
        Verdict::AskFirst { preview }
    };
    match judge(&as_click, el, None, screens, never_show) {
        Verdict::AskFirst { preview } => named.map_or(Verdict::AskFirst { preview }, ask),
        Verdict::Allow => match named {
            Some(e) if drop && DROP_DELETES.is_match(&e.name) => ask(e),
            _ => Verdict::Allow,
        },
        other => other,
    }
}

/// The start question: the goal as a sentence, then what will happen.
fn start_preview(goal: &str) -> String {
    let goal = goal.trim();
    if goal.is_empty() {
        START_NOTE.to_string()
    } else if goal.ends_with(['.', '?', '!']) {
        format!("{goal} {START_NOTE}")
    } else {
        format!("{goal}. {START_NOTE}")
    }
}

fn centre(r: &Rect) -> Point {
    Point { x: r.x + r.width / 2.0, y: r.y + r.height / 2.0 }
}

fn is_button(e: &Element) -> bool {
    e.role.ends_with("Button") || e.role == "AXCheckBox"
}

/// True if the focused element's window (or, with no focus, any window) has a
/// default button the helper couldn't read.
fn default_unknown(elements: &[Element], focused: Option<&Element>) -> bool {
    match focused {
        Some(f) => {
            f.default_button_unknown
                || elements.iter().any(|e| {
                    e.default_button_unknown && e.app_bundle == f.app_bundle && e.window_title == f.window_title
                })
        }
        None => elements.iter().any(|e| e.default_button_unknown),
    }
}

/// Default buttons in the focused element's window, or every default button
/// when that can't be told.
fn default_buttons(elements: &[Element], focused: Option<&Element>) -> Vec<Element> {
    let all: Vec<&Element> = elements.iter().filter(|e| e.default_button).collect();
    let same_window: Vec<&Element> = match focused {
        Some(f) => all
            .iter()
            .copied()
            .filter(|e| e.app_bundle == f.app_bundle && e.window_title == f.window_title)
            .collect(),
        None => vec![],
    };
    let pick = if same_window.is_empty() { all } else { same_window };
    pick.into_iter().cloned().collect()
}

/// Screen text as one line, so it can't pose as another outline entry.
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// The element list for the model: at most 400 entries, never-show windows
/// and notification banners left out.
fn outline(elements: &[Element], never_show: &NeverShow) -> String {
    elements
        .iter()
        .filter(|e| !never_show.hides(e) && !e.app_bundle.eq_ignore_ascii_case(NOTIFICATION_CENTER))
        .take(OUTLINE_CAP)
        .map(|e| {
            let mut notes = String::new();
            if e.secure {
                notes.push_str(" [password box]");
            }
            if !e.enabled {
                notes.push_str(" [disabled]");
            }
            if e.default_button {
                notes.push_str(" [default button]");
            }
            format!(
                "{} {} \"{}\" at {:.0},{:.0} size {:.0}x{:.0} in \"{}\"{notes}",
                one_line(&e.id.0),
                one_line(&e.role),
                one_line(&e.name),
                e.frame.x,
                e.frame.y,
                e.frame.width,
                e.frame.height,
                one_line(&e.window_title),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn describe(action: &ComputerAction, target: Option<&Element>) -> String {
    let what = |fallback: String| match target {
        Some(e) if !e.name.is_empty() => format!("\"{}\"", e.name),
        _ => fallback,
    };
    match action {
        ComputerAction::Click { target: t, button, count } => {
            let verb = match (button, count) {
                (Button::Right, _) => "Right-clicked",
                (_, 2) => "Double-clicked",
                _ => "Clicked",
            };
            let fallback = match t {
                Target::Point(p) => format!("at ({:.0}, {:.0})", p.x, p.y),
                Target::Element(id) => format!("item {}", id.0),
            };
            format!("{verb} {}", what(fallback))
        }
        ComputerAction::Drag { from, to } => {
            format!("Dragged from ({:.0}, {:.0}) to ({:.0}, {:.0})", from.x, from.y, to.x, to.y)
        }
        ComputerAction::Scroll { dir, amount, .. } => {
            let d = match dir {
                Dir::Up => "up",
                Dir::Down => "down",
                Dir::Left => "left",
                Dir::Right => "right",
            };
            format!("Scrolled {d} {amount}")
        }
        // The log is kept for 7 days, so it never holds what was typed.
        ComputerAction::Type { text } => {
            let field = match target {
                Some(e) if !e.name.is_empty() => format!("\"{}\"", one_line(&e.name)),
                _ => "the focused field".into(),
            };
            let n = text.chars().count();
            let unit = if n == 1 { "character" } else { "characters" };
            format!("Typed {n} {unit} into {field}")
        }
        ComputerAction::Press { combo } => format!("Pressed {combo}"),
        ComputerAction::OpenApp { name } => format!("Opened {name}"),
        ComputerAction::Look { .. } => "Looked at the screen again.".into(),
        ComputerAction::Done { summary } => format!("Finished: {summary}"),
        ComputerAction::GiveUp { reason } => format!("Gave up: {reason}"),
        ComputerAction::AskUser { question } => format!("Asked you: {question}"),
    }
}

// ------------------------------------------------------------ test stand-ins

/// A clock that only moves when told to.
pub struct FakeClock {
    now: Mutex<Instant>,
}

impl Default for FakeClock {
    fn default() -> Self {
        Self { now: Mutex::new(Instant::now()) }
    }
}

impl FakeClock {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn advance(&self, by: Duration) {
        let mut now = self.now.lock().unwrap_or_else(|e| e.into_inner());
        *now += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        *self.now.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What the fake model was shown on one call.
#[derive(Debug, Clone)]
pub struct ModelCall {
    pub goal: String,
    pub png: Vec<u8>,
    pub outline: String,
    pub history: Vec<String>,
}

type Hook = Box<dyn Fn(usize) + Send + Sync>;

/// Scripted model: answers from a queue, and says it can't answer when empty.
#[derive(Default)]
pub struct FakeVisionModel {
    replies: Mutex<VecDeque<Result<(String, Value), ModelError>>>,
    calls: Mutex<Vec<ModelCall>>,
    hook: Mutex<Option<Hook>>,
}

impl FakeVisionModel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&self, tool: &str, args: Value) {
        self.replies.lock().unwrap_or_else(|e| e.into_inner()).push_back(Ok((tool.into(), args)));
    }
    pub fn push_error(&self, e: ModelError) {
        self.replies.lock().unwrap_or_else(|e| e.into_inner()).push_back(Err(e));
    }
    /// Runs `f(call_number)` (from 0) while the model "thinks", before it answers,
    /// so a test can change the screen between the look and the action.
    pub fn on_call(&self, f: impl Fn(usize) + Send + Sync + 'static) {
        *self.hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    }
    pub fn calls(&self) -> Vec<ModelCall> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl VisionModel for FakeVisionModel {
    async fn next_action(
        &self,
        goal: &str,
        screenshot_png: &[u8],
        outline: &str,
        history: &[String],
    ) -> Result<(String, Value), ModelError> {
        let n = {
            let mut calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
            calls.push(ModelCall {
                goal: goal.into(),
                png: screenshot_png.to_vec(),
                outline: outline.into(),
                history: history.to_vec(),
            });
            calls.len() - 1
        };
        if let Some(hook) = self.hook.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            hook(n);
        }
        self.replies.lock().unwrap_or_else(|e| e.into_inner()).pop_front().unwrap_or(Err(ModelError::BadReply))
    }
}
