//! Computer control: typed screen actions, risk rules and hard stops.

pub mod action;
pub mod helper;
pub mod redact;
pub mod rules;
pub mod session;
pub mod vision;

pub use action::{
    Button, ComputerAction, Dir, Element, ElementId, Point, Rect, Target, parse_action,
};
pub use helper::{
    BarState, Capture, FakeHelper, HelperError, HelperEvent, InputHelper, Permission,
};
pub use redact::redact;
pub use rules::{NeverShow, Verdict, judge};
pub use session::{
    Budget, Clock, FakeClock, FakeVisionModel, Limit, Limits, ModelCall, NoBudget, Session,
    SessionDeps, SessionState, StepLog, SystemClock, VisionModel,
};
pub use vision::{OpenAiVisionModel, SpendBudget, computer_tool_schemas};
