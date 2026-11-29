//! Computer control: typed screen actions, risk rules and hard stops.

pub mod action;
pub mod rules;

pub use action::{
    Button, ComputerAction, Dir, Element, ElementId, Point, Rect, Target, parse_action,
};
pub use rules::{NeverShow, Verdict, judge};
