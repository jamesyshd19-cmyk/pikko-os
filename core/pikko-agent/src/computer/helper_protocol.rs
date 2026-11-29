//! The helper socket's wire format: one JSON request per line, one JSON
//! response per line, mirroring every `InputHelper` method.

use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::action::{ComputerAction, Element, Point, Rect};
use super::helper::{BarState, Capture, HelperError, HelperEvent, InputHelper, Permission};

/// The largest request line the helper reads (typed text is the big one).
pub const MAX_REQUEST_BYTES: u64 = 1024 * 1024;
/// The largest response line the client reads (a screen image is the big one).
pub const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) const GARBLED: &str = "The screen helper sent something I didn't understand.";
const BAD_REQUEST: &str = "The screen helper didn't understand that request.";
const TOO_BIG: &str = "That request was too big.";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Screens,
    Capture { window: Option<String> },
    Elements,
    ElementAt { at: Point },
    Focused,
    Perform { action: ComputerAction },
    /// "Was there hardware input in the last `window_ms` milliseconds?"
    UserActiveSince { window_ms: u64 },
    Bar { state: BarState },
    Events,
    /// Opens the System Settings pane for one permission. Sent only when the
    /// person asks for it; the helper never does this on its own.
    OpenSettings { which: Permission },
}

/// A screen image on the wire: the PNG travels as base64.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireCapture {
    pub png: String,
    pub origin: Point,
    pub scale: f64,
}

impl WireCapture {
    pub fn from_capture(c: &Capture) -> Self {
        Self {
            png: base64::engine::general_purpose::STANDARD.encode(&c.png),
            origin: c.origin,
            scale: c.scale,
        }
    }

    /// None if the image isn't valid base64.
    pub fn into_capture(self) -> Option<Capture> {
        let png = base64::engine::general_purpose::STANDARD.decode(self.png).ok()?;
        Some(Capture { png, origin: self.origin, scale: self.scale })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Response {
    Screens(Vec<Rect>),
    Capture(WireCapture),
    Elements(Vec<Element>),
    Element(Option<Element>),
    Active(bool),
    Events(Vec<HelperEvent>),
    Done,
    Error(HelperError),
}

/// Runs one request against a helper.
pub async fn handle(helper: &dyn InputHelper, req: Request) -> Response {
    let answer = match req {
        Request::Screens => helper.screens().await.map(Response::Screens),
        Request::Capture { window } => helper
            .capture(window.as_deref())
            .await
            .map(|c| Response::Capture(WireCapture::from_capture(&c))),
        Request::Elements => helper.elements().await.map(Response::Elements),
        Request::ElementAt { at } => helper.element_at(at).await.map(Response::Element),
        Request::Focused => helper.focused().await.map(Response::Element),
        Request::Perform { action } => helper.perform(&action).await.map(|()| Response::Done),
        Request::UserActiveSince { window_ms } => {
            match Instant::now().checked_sub(Duration::from_millis(window_ms)) {
                Some(since) => helper.user_active_since(since).await.map(Response::Active),
                // A window longer than this computer has been on: say "active",
                // the answer that pauses rather than acts.
                None => Ok(Response::Active(true)),
            }
        }
        Request::Bar { state } => helper.bar(state).await.map(|()| Response::Done),
        Request::Events => helper.events().await.map(Response::Events),
        Request::OpenSettings { which } => helper.open_settings(which).await.map(|()| Response::Done),
    };
    answer.unwrap_or_else(Response::Error)
}

async fn write_line(write: &mut (impl AsyncWriteExt + Unpin), response: &Response) -> bool {
    let Ok(mut out) = serde_json::to_vec(response) else { return false };
    out.push(b'\n');
    write.write_all(&out).await.is_ok()
}

/// Answers requests on one connection until it closes. Each line is
/// answered in order; a line that isn't a request gets an error answer.
/// A line longer than `MAX_REQUEST_BYTES` is refused and the connection closed.
pub async fn serve_connection(helper: &dyn InputHelper, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read.take(MAX_REQUEST_BYTES + 1));
    loop {
        let mut line = Vec::new();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if !line.ends_with(b"\n") && reader.get_ref().limit() == 0 {
            let refused = Response::Error(HelperError::Failed(TOO_BIG.into()));
            write_line(&mut write, &refused).await;
            return;
        }
        let response = match serde_json::from_slice::<Request>(line.trim_ascii()) {
            Ok(req) => handle(helper, req).await,
            Err(_) => Response::Error(HelperError::Failed(BAD_REQUEST.into())),
        };
        if !write_line(&mut write, &response).await {
            return;
        }
        // The next request gets its own byte budget.
        reader.get_mut().set_limit(MAX_REQUEST_BYTES + 1);
    }
}

/// Sends one request on a fresh connection and reads the one answer line.
/// An `Error` answer becomes `Err`.
pub(crate) async fn exchange(path: &Path, req: &Request) -> Result<Response, HelperError> {
    let garbled = || HelperError::Failed(GARBLED.into());
    let mut line = serde_json::to_vec(req).map_err(|_| garbled())?;
    line.push(b'\n');
    let stream = UnixStream::connect(path).await.map_err(|_| HelperError::Unreachable)?;
    let (read, mut write) = stream.into_split();
    write.write_all(&line).await.map_err(|_| HelperError::Unreachable)?;
    let mut reader = BufReader::new(read.take(MAX_RESPONSE_BYTES));
    let mut answer = Vec::new();
    let n = reader.read_until(b'\n', &mut answer).await.map_err(|_| HelperError::Unreachable)?;
    if n == 0 {
        // Hung up without answering: it stopped or crashed.
        return Err(HelperError::Unreachable);
    }
    if !answer.ends_with(b"\n") {
        return Err(garbled());
    }
    match serde_json::from_slice::<Response>(&answer).map_err(|_| garbled())? {
        Response::Error(e) => Err(e),
        other => Ok(other),
    }
}
