//! Mouse and keyboard input, posted from a private event source so the
//! person's own held keys never mix in.
//!
//! Every action is built in full before anything is posted, as groups that
//! each leave no button or key held down. The stop flag is checked between
//! groups, never inside one, so a Stop can't leave a key stuck down.

use std::thread::sleep;
use std::time::Duration;

use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventType, CGMouseButton, CGScrollEventUnit,
};
use pikko_agent::computer::{Button, HelperError, Point};

use crate::logic::{KeyStroke, drag_path, scroll_lines};

const CANT_MAKE: &str = "I couldn't make that mouse or keyboard event.";
const DRAG_STEPS: usize = 12;

/// Events posted together, then a pause before the next group.
struct Group {
    events: Vec<CFRetained<CGEvent>>,
    pause: Duration,
}

/// What to do, as plain data, so it can be handed to the thread that posts it.
pub enum Plan {
    Click { at: Point, button: Button, count: u8 },
    Drag { from: Point, to: Point },
    Scroll { at: Option<Point>, dir: pikko_agent::computer::Dir, amount: u8 },
    Type(Vec<Vec<u16>>),
    Press(KeyStroke),
}

/// Builds every event for `plan`, then posts them, stopping between groups
/// once `stop()` says so. Nothing is posted if any event can't be made. An
/// action cut short by Stop answers `Failed("Stopped.")`, so the step log
/// never records something that didn't fully happen.
pub fn run(plan: &Plan, stop: &dyn Fn() -> bool) -> Result<(), HelperError> {
    let mut b = Builder::new()?;
    match plan {
        Plan::Click { at, button, count } => b.click(*at, *button, *count)?,
        Plan::Drag { from, to } => b.drag(*from, *to)?,
        Plan::Scroll { at, dir, amount } => {
            if let Some(p) = at {
                b.move_to(*p)?;
            }
            b.scroll(*dir, *amount)?;
        }
        Plan::Type(chunks) => b.type_text(chunks)?,
        Plan::Press(key) => b.press(*key)?,
    }
    if b.post(stop) { Ok(()) } else { Err(stopped()) }
}

/// The answer for an action Stop prevented or cut short.
pub fn stopped() -> HelperError {
    HelperError::Failed("Stopped.".into())
}

struct Builder {
    source: CFRetained<CGEventSource>,
    groups: Vec<Group>,
}

fn at(p: Point) -> CGPoint {
    CGPoint { x: p.x, y: p.y }
}

impl Builder {
    fn new() -> Result<Self, HelperError> {
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .ok_or_else(|| HelperError::Failed(CANT_MAKE.into()))?;
        Ok(Self { source, groups: Vec::new() })
    }

    fn group(&mut self, events: Vec<Option<CFRetained<CGEvent>>>, pause_ms: u64) -> Result<(), HelperError> {
        let events = events
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| HelperError::Failed(CANT_MAKE.into()))?;
        self.groups.push(Group { events, pause: Duration::from_millis(pause_ms) });
        Ok(())
    }

    fn mouse(&self, kind: CGEventType, p: Point, button: CGMouseButton) -> Option<CFRetained<CGEvent>> {
        CGEvent::new_mouse_event(Some(&self.source), kind, at(p), button)
    }

    fn move_to(&mut self, p: Point) -> Result<(), HelperError> {
        let e = self.mouse(CGEventType::MouseMoved, p, CGMouseButton::Left);
        self.group(vec![e], 40)
    }

    /// One or two clicks at `p`; each press-and-release is one group.
    fn click(&mut self, p: Point, button: Button, count: u8) -> Result<(), HelperError> {
        let (down, up, b) = match button {
            Button::Left => (CGEventType::LeftMouseDown, CGEventType::LeftMouseUp, CGMouseButton::Left),
            Button::Right => (CGEventType::RightMouseDown, CGEventType::RightMouseUp, CGMouseButton::Right),
        };
        self.move_to(p)?;
        for n in 1..=i64::from(count.clamp(1, 2)) {
            let d = self.mouse(down, p, b);
            let u = self.mouse(up, p, b);
            for e in [&d, &u].into_iter().flatten() {
                CGEvent::set_integer_value_field(Some(e), CGEventField::MouseEventClickState, n);
            }
            self.group(vec![d, u], 30)?;
        }
        Ok(())
    }

    /// Press at `from`, move to `to`, let go: one group, so the button is
    /// always released.
    fn drag(&mut self, from: Point, to: Point) -> Result<(), HelperError> {
        self.move_to(from)?;
        let mut events = vec![self.mouse(CGEventType::LeftMouseDown, from, CGMouseButton::Left)];
        for p in drag_path(from, to, DRAG_STEPS) {
            events.push(self.mouse(CGEventType::LeftMouseDragged, p, CGMouseButton::Left));
        }
        events.push(self.mouse(CGEventType::LeftMouseUp, to, CGMouseButton::Left));
        // Posted with small gaps inside the group so apps see a real drag.
        let events = events
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| HelperError::Failed(CANT_MAKE.into()))?;
        self.groups.push(Group { events, pause: Duration::from_millis(40) });
        Ok(())
    }

    fn scroll(&mut self, dir: pikko_agent::computer::Dir, amount: u8) -> Result<(), HelperError> {
        let (vertical, horizontal) = scroll_lines(dir, amount);
        let e = CGEvent::new_scroll_wheel_event2(
            Some(&self.source),
            CGScrollEventUnit::Line,
            2,
            vertical,
            horizontal,
            0,
        );
        self.group(vec![e], 40)
    }

    /// Text as key events carrying the characters; each chunk is a down/up pair.
    fn type_text(&mut self, chunks: &[Vec<u16>]) -> Result<(), HelperError> {
        for chunk in chunks {
            let down = CGEvent::new_keyboard_event(Some(&self.source), 0, true);
            let up = CGEvent::new_keyboard_event(Some(&self.source), 0, false);
            for e in [&down, &up].into_iter().flatten() {
                // SAFETY: `chunk` is valid UTF-16 of the given length and is
                // copied by the call.
                unsafe { CGEvent::keyboard_set_unicode_string(Some(e), chunk.len() as _, chunk.as_ptr()) };
            }
            self.group(vec![down, up], 8)?;
        }
        Ok(())
    }

    /// One allowed key, with its modifiers set as flags on both events, so
    /// no modifier key is ever left down.
    fn press(&mut self, key: KeyStroke) -> Result<(), HelperError> {
        let down = CGEvent::new_keyboard_event(Some(&self.source), key.keycode, true);
        let up = CGEvent::new_keyboard_event(Some(&self.source), key.keycode, false);
        for e in [&down, &up].into_iter().flatten() {
            CGEvent::set_flags(Some(e), CGEventFlags(key.flags()));
        }
        self.group(vec![down, up], 30)
    }

    /// Posts every group in order. Stops between groups once `stop()` says
    /// so; true if every group was posted.
    fn post(self, stop: &dyn Fn() -> bool) -> bool {
        for g in self.groups {
            if stop() {
                return false;
            }
            let many = g.events.len() > 2;
            for e in &g.events {
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(e));
                if many {
                    sleep(Duration::from_millis(12));
                }
            }
            sleep(g.pause);
        }
        true
    }
}

/// Seconds since the last hardware mouse or keyboard event. Pikko's own
/// events come from a private source and are not hardware events.
pub fn seconds_since_hardware_input() -> f64 {
    // kCGAnyInputEventType is ~0.
    CGEventSource::seconds_since_last_event_type(CGEventSourceStateID::HIDSystemState, CGEventType(!0))
}
