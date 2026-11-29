//! agentd's side of the helper: it starts `pikko-input-helper` as its own
//! child and talks to it over a socket pair the child gets as fd 3.
//!
//! The helper is never reached through a file on disk, so no other process
//! can use the screen and input permissions it holds. Because agentd starts
//! it without disclaiming responsibility, macOS checks those permissions
//! against agentd: a process that starts the helper itself gets none of them.

use std::os::unix::net::UnixStream as StdStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use super::action::{ComputerAction, Element, Point, Rect};
use super::helper::{BarState, Capture, HelperError, HelperEvent, InputHelper, Permission};
use super::helper_protocol::{GARBLED, MAX_RESPONSE_BYTES, Request, Response};

const SLOW: &str = "The screen helper took too long to answer.";

/// Starts a helper and hands back this side of its socket pair, plus the
/// child process if there is one (so it can be stopped).
pub trait Launch: Send + Sync {
    fn launch(&self) -> std::io::Result<(StdStream, Option<Child>)>;
}

/// Starts a real program with the far end of a fresh socket pair as fd 3.
#[derive(Debug, Clone)]
pub struct ChildLauncher {
    program: PathBuf,
    args: Vec<String>,
}

impl ChildLauncher {
    /// `program --fd 3`.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), args: vec!["--fd".into(), "3".into()] }
    }

    /// `pikko-input-helper` in the same folder as the running program (agentd).
    pub fn beside_this_program() -> std::io::Result<Self> {
        let me = std::env::current_exe()?;
        let dir = me.parent().ok_or_else(|| std::io::Error::other("no folder for this program"))?;
        Ok(Self::new(dir.join("pikko-input-helper")))
    }

    pub fn with_args<I, S>(self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self { args: args.into_iter().map(Into::into).collect(), ..self }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }
}

impl Launch for ChildLauncher {
    fn launch(&self) -> std::io::Result<(StdStream, Option<Child>)> {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;

        let (ours, theirs) = StdStream::pair()?;
        let fd = theirs.as_raw_fd();
        let mut cmd = std::process::Command::new(&self.program);
        cmd.args(&self.args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null());
        // SAFETY: the closure runs in the child between fork and exec and only
        // calls dup2 and fcntl, which are async-signal-safe. It puts the
        // child's end at fd 3 without close-on-exec, so the program keeps it.
        unsafe {
            cmd.pre_exec(move || {
                let ok = if fd == 3 {
                    libc::fcntl(3, libc::F_SETFD, 0) != -1
                } else {
                    libc::dup2(fd, 3) != -1
                };
                if ok { Ok(()) } else { Err(std::io::Error::last_os_error()) }
            });
        }
        let child = cmd.spawn()?;
        // Only the child holds the far end now, so its exit is seen as a hang-up.
        drop(theirs);
        Ok((ours, Some(child)))
    }
}

struct Conn {
    reader: BufReader<tokio::io::Take<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
    child: Option<Child>,
}

impl Conn {
    fn start(launcher: &dyn Launch) -> Result<Self, HelperError> {
        let (stream, child) = launcher.launch().map_err(|_| HelperError::Unreachable)?;
        let mut conn = Self::over(stream).map_err(|_| HelperError::Unreachable);
        if let Ok(c) = &mut conn {
            c.child = child;
        } else if let Some(mut c) = child {
            let _ = c.kill();
            let _ = c.wait();
        }
        conn
    }

    fn over(stream: StdStream) -> std::io::Result<Self> {
        stream.set_nonblocking(true)?;
        let (read, writer) = tokio::net::UnixStream::from_std(stream)?.into_split();
        Ok(Self { reader: BufReader::new(read.take(MAX_RESPONSE_BYTES)), writer, child: None })
    }

    /// One request, one answer line. Any failure here means the pair can't
    /// be trusted for the next request.
    async fn exchange(&mut self, req: &Request) -> Result<Response, HelperError> {
        let mut line = serde_json::to_vec(req).map_err(|_| unexpected())?;
        line.push(b'\n');
        self.writer.write_all(&line).await.map_err(|_| HelperError::Unreachable)?;
        self.reader.get_mut().set_limit(MAX_RESPONSE_BYTES);
        let mut answer = Vec::new();
        let n = self.reader.read_until(b'\n', &mut answer).await.map_err(|_| HelperError::Unreachable)?;
        if n == 0 {
            // Hung up without answering: it stopped or crashed.
            return Err(HelperError::Unreachable);
        }
        if !answer.ends_with(b"\n") {
            return Err(unexpected());
        }
        serde_json::from_slice(&answer).map_err(|_| unexpected())
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Talks to one helper child at a time, one request at a time.
///
/// The helper is started on first use. If it stops answering in time, hangs
/// up, or answers nonsense, it is killed, the call fails, and the next call
/// starts a fresh one; nothing is retried by itself, so an action is never
/// sent twice. If it can't be started, calls are `Unreachable`.
pub struct RemoteHelper {
    launcher: Box<dyn Launch>,
    timeout: Duration,
    conn: tokio::sync::Mutex<Option<Conn>>,
}

impl RemoteHelper {
    /// The default wait for one answer.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

    pub fn new(launcher: Box<dyn Launch>) -> Self {
        Self { launcher, timeout: Self::DEFAULT_TIMEOUT, conn: tokio::sync::Mutex::new(None) }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sends `req` and keeps the answer `pick` accepts. Any other kind of
    /// answer means the helper is confused, so it is replaced.
    async fn ask<T>(&self, req: &Request, pick: impl FnOnce(Response) -> Option<T>) -> Result<T, HelperError> {
        let answer = self.call(req).await?;
        match pick(answer) {
            Some(v) => Ok(v),
            None => {
                *self.conn.lock().await = None;
                Err(unexpected())
            }
        }
    }

    async fn call(&self, req: &Request) -> Result<Response, HelperError> {
        let mut slot = self.conn.lock().await;
        if slot.is_none() {
            *slot = Some(Conn::start(&*self.launcher)?);
        }
        let conn = slot.as_mut().expect("just filled");
        let outcome = tokio::time::timeout(self.timeout, conn.exchange(req))
            .await
            .unwrap_or_else(|_| Err(HelperError::Failed(SLOW.into())));
        match outcome {
            Ok(Response::Error(e)) => Err(e),
            Ok(answer) => Ok(answer),
            Err(e) => {
                // Silent, gone or garbled: stop it; the next call starts a new one.
                *slot = None;
                Err(e)
            }
        }
    }
}

fn unexpected() -> HelperError {
    HelperError::Failed(GARBLED.into())
}

#[async_trait]
impl InputHelper for RemoteHelper {
    async fn screens(&self) -> Result<Vec<Rect>, HelperError> {
        self.ask(&Request::Screens, |r| match r {
            Response::Screens(s) => Some(s),
            _ => None,
        })
        .await
    }
    async fn capture(&self, window: Option<&str>) -> Result<Capture, HelperError> {
        let req = Request::Capture { window: window.map(str::to_string) };
        self.ask(&req, |r| match r {
            Response::Capture(c) => c.into_capture(),
            _ => None,
        })
        .await
    }
    async fn elements(&self) -> Result<Vec<Element>, HelperError> {
        self.ask(&Request::Elements, |r| match r {
            Response::Elements(e) => Some(e),
            _ => None,
        })
        .await
    }
    async fn element_at(&self, p: Point) -> Result<Option<Element>, HelperError> {
        self.ask(&Request::ElementAt { at: p }, |r| match r {
            Response::Element(e) => Some(e),
            _ => None,
        })
        .await
    }
    async fn focused(&self) -> Result<Option<Element>, HelperError> {
        self.ask(&Request::Focused, |r| match r {
            Response::Element(e) => Some(e),
            _ => None,
        })
        .await
    }
    async fn perform(&self, a: &ComputerAction) -> Result<(), HelperError> {
        self.ask(&Request::Perform { action: a.clone() }, done).await
    }
    async fn user_active_since(&self, t: Instant) -> Result<bool, HelperError> {
        let window_ms = u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.ask(&Request::UserActiveSince { window_ms }, |r| match r {
            Response::Active(a) => Some(a),
            _ => None,
        })
        .await
    }
    async fn bar(&self, state: BarState) -> Result<(), HelperError> {
        self.ask(&Request::Bar { state }, done).await
    }
    async fn events(&self) -> Result<Vec<HelperEvent>, HelperError> {
        self.ask(&Request::Events, |r| match r {
            Response::Events(e) => Some(e),
            _ => None,
        })
        .await
    }
    async fn open_settings(&self, which: Permission) -> Result<(), HelperError> {
        self.ask(&Request::OpenSettings { which }, done).await
    }
}

fn done(r: Response) -> Option<()> {
    matches!(r, Response::Done).then_some(())
}
