//! The fixed list of things the assistant may do on screen.

use serde::{Deserialize, Serialize};
use serde_json::Value;

const CANT: &str = "I can't do that on screen.";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ElementId(pub String);

/// A position in screen points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// A rectangle in screen points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.x + self.width && p.y >= self.y && p.y < self.y + self.height
    }
}

/// One thing on screen, as the accessibility tree describes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Element {
    pub id: ElementId,
    pub role: String,
    pub name: String,
    pub frame: Rect,
    pub secure: bool,
    pub enabled: bool,
    pub app_bundle: String,
    pub window_title: String,
    /// True when this is the button Enter would press in its window.
    pub default_button: bool,
    /// True when this element's window has a default button that couldn't
    /// be read, so what Enter would press is unknown (O2).
    #[serde(default)]
    pub default_button_unknown: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Element(ElementId),
    Point(Point),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComputerAction {
    Look { window: Option<String> },
    Click { target: Target, button: Button, count: u8 },
    Drag { from: Point, to: Point },
    Scroll { dir: Dir, amount: u8, element: Option<ElementId> },
    Type { text: String },
    Press { combo: String },
    OpenApp { name: String },
    Done { summary: String },
    GiveUp { reason: String },
    AskUser { question: String },
}

fn str_arg(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("Missing \"{key}\"."))
}

fn element_arg(args: &Value, key: &str) -> Option<ElementId> {
    match args.get(key)? {
        Value::String(s) if !s.is_empty() => Some(ElementId(s.clone())),
        Value::Number(n) => Some(ElementId(n.to_string())),
        _ => None,
    }
}

fn point_arg(v: Option<&Value>, what: &str) -> Result<Point, String> {
    let v = v.ok_or_else(|| format!("Missing \"{what}\"."))?;
    match (v.get("x").and_then(Value::as_f64), v.get("y").and_then(Value::as_f64)) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Ok(Point { x, y }),
        _ => Err(format!("\"{what}\" needs x and y.")),
    }
}

/// Maps a wire tool name (such as `computer__pointer__click`) and its
/// arguments to a typed action. Anything else is rejected.
pub fn parse_action(tool_name: &str, args: &Value) -> Result<ComputerAction, String> {
    match tool_name {
        "computer__screen__look" => Ok(ComputerAction::Look {
            window: args.get("window").and_then(Value::as_str).map(str::to_string),
        }),
        "computer__pointer__click" => {
            let button = match args.get("button").and_then(Value::as_str).unwrap_or("left") {
                "left" => Button::Left,
                "right" => Button::Right,
                _ => return Err("The button must be left or right.".into()),
            };
            let count = match args.get("count") {
                None => 1,
                Some(v) => match v.as_u64() {
                    Some(1) => 1,
                    Some(2) => 2,
                    _ => return Err("The click count must be 1 or 2.".into()),
                },
            };
            let target = if let Some(id) = element_arg(args, "element") {
                Target::Element(id)
            } else if args.get("x").is_some() || args.get("y").is_some() {
                Target::Point(point_arg(Some(args), "x,y")?)
            } else {
                return Err("A click needs an element or an x,y position.".into());
            };
            Ok(ComputerAction::Click { target, button, count })
        }
        "computer__pointer__drag" => Ok(ComputerAction::Drag {
            from: point_arg(args.get("from"), "from")?,
            to: point_arg(args.get("to"), "to")?,
        }),
        "computer__pointer__scroll" => {
            let dir = match args.get("direction").and_then(Value::as_str) {
                Some("up") => Dir::Up,
                Some("down") => Dir::Down,
                Some("left") => Dir::Left,
                Some("right") => Dir::Right,
                _ => return Err("The direction must be up, down, left or right.".into()),
            };
            let amount = match args.get("amount").and_then(Value::as_u64) {
                Some(n @ 1..=10) => n as u8,
                _ => return Err("The scroll amount must be from 1 to 10.".into()),
            };
            Ok(ComputerAction::Scroll { dir, amount, element: element_arg(args, "element") })
        }
        "computer__keyboard__type" => Ok(ComputerAction::Type { text: str_arg(args, "text")? }),
        "computer__keyboard__press" => Ok(ComputerAction::Press {
            combo: str_arg(args, "combo")?.trim().to_lowercase(),
        }),
        "computer__app__open" => Ok(ComputerAction::OpenApp { name: str_arg(args, "name")? }),
        "computer__session__done" => Ok(ComputerAction::Done { summary: str_arg(args, "summary")? }),
        "computer__session__give_up" => Ok(ComputerAction::GiveUp { reason: str_arg(args, "reason")? }),
        "computer__session__ask_user" => {
            Ok(ComputerAction::AskUser { question: str_arg(args, "question")? })
        }
        _ => Err(CANT.into()),
    }
}
