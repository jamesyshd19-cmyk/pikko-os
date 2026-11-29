//! Computer control: typed screen actions, risk rules and hard stops.

pub mod action;
pub mod helper;
pub mod helper_protocol;
pub mod redact;
pub mod remote;
pub mod rules;
pub mod session;
pub mod vision;

pub use action::{
    Button, ComputerAction, Dir, Element, ElementId, Point, Rect, Target, parse_action,
};
pub use helper::{
    BarState, Capture, FakeHelper, HelperError, HelperEvent, InputHelper, Permission,
};
pub use remote::{ChildLauncher, Launch, RemoteHelper};
pub use helper_protocol::{Envelope, Request, Response, serve_connection};
pub use redact::{must_hide, redact};
pub use rules::{NeverShow, Verdict, judge};
pub use session::{
    Budget, Clock, FakeClock, FakeVisionModel, Limit, Limits, ModelCall, NoBudget, Session,
    SessionDeps, SessionState, StepLog, SystemClock, VisionModel,
};
pub use vision::{OpenAiVisionModel, SpendBudget, computer_tool_schemas};
