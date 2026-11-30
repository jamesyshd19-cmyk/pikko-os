//! `pikko`: a command-line client for the Pikko assistant.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};
use pikko_agent::Tier;
use pikko_agent::text::strip_control;
use pikko_agent::ipc::{Request, Response};
use pikko_agent::paths::{SocketPathError, default_socket};
use uuid::Uuid;

mod updates_cmd;

#[derive(Parser)]
#[command(name = "pikko", about = "Ask your computer to do things in plain words")]
struct Cli {
    /// Where the assistant is listening (normally found automatically).
    #[arg(long, global = true, env = "PIKKO_SOCKET")]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Ask for something, for example: pikko ask "brightness up"
    Ask {
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
    },
    /// Say yes to something that is waiting for your OK.
    Approve { id: Uuid },
    /// Say no to something that is waiting for your OK.
    Decline { id: Uuid },
    /// Put back the last change.
    Undo,
    /// Show what has been done.
    History,
    /// Permanently empty the area where cleaned-up files wait (asks first).
    EmptyStaging,
    /// Turn "This device only" on or off: on means nothing goes to the cloud.
    DeviceOnly { state: OnOff },
    /// Show or change what the assistant may do on its own.
    Tiers {
        #[command(subcommand)]
        action: Option<TierCmd>,
    },
    /// Show whether Pikko updates itself, or turn that on or off.
    Updates {
        #[command(subcommand)]
        action: Option<UpdatesCmd>,
    },
}

#[derive(Subcommand)]
enum UpdatesCmd {
    /// Show whether automatic updates are on, this version and the last check.
    Status,
    /// Let Pikko install its own updates (the default).
    On,
    /// Stop automatic updates. On Ubuntu this needs: sudo pikko updates off
    Off,
}

#[derive(Clone, clap::ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Subcommand)]
enum TierCmd {
    /// Confirm your settings after I found them damaged.
    Ok,
    /// For example: pikko tiers set display.brightness asks_first
    Set { action: String, tier: String },
}

fn parse_tier(s: &str) -> Option<Tier> {
    serde_json::from_value(serde_json::Value::String(s.replace('-', "_"))).ok()
}

fn tier_words(t: Tier) -> &'static str {
    match t {
        Tier::JustDoesIt => "just does it",
        Tier::AsksFirst => "asks first",
        Tier::Off => "off",
        Tier::UserOnly => "only you can do this",
    }
}

fn ago(unix: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    ago_at(unix, now)
}

fn ago_at(unix: u64, now: u64) -> String {
    let secs = now.saturating_sub(unix);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        86_400..=172_799 => "1 day ago".into(),
        _ => format!("{} days ago", secs / 86_400),
    }
}

fn send(socket: &PathBuf, req: &Request) -> Result<Response, String> {
    let unreachable = || "I couldn't reach the assistant. Is it running?".to_string();
    let mut stream = UnixStream::connect(socket).map_err(|_| unreachable())?;
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|_| unreachable())?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).map_err(|_| unreachable())?;
    serde_json::from_str(&reply).map_err(|_| "I got an answer I couldn't understand.".to_string())
}

/// Prints a response and returns the exit code: 0 fine, 1 error, 2 refused.
fn show(resp: Response) -> u8 {
    let line = |s: &str| strip_control(s, false);
    let block = |s: &str| strip_control(s, true);
    match resp {
        Response::Done { message } => {
            println!("{}", block(&message));
            0
        }
        Response::NeedsApproval { id, summary, details, not_run } => {
            println!("{}", line(&summary));
            for d in details.iter().take(8) {
                println!("  {}", line(d));
            }
            if details.len() > 8 {
                println!("  ...and {} more", details.len() - 8);
            }
            if !not_run.is_empty() {
                println!("Not run yet: {}", line(&not_run.join(", ")));
            }
            println!("Approval id: {id}");
            println!("To go ahead, run: pikko approve {id}");
            0
        }
        Response::Refused { message } => {
            println!("{}", block(&message));
            2
        }
        Response::History(items) => {
            if items.is_empty() {
                println!("Nothing has been done yet.");
            }
            for i in items {
                let undo = if i.undoable { " (can be put back)" } else { "" };
                println!("{}: {}{undo}", ago(i.at_unix), line(&i.summary));
            }
            0
        }
        Response::Tiers(items) => {
            for i in items {
                println!("{:<24} {}", line(&i.action), tier_words(i.tier));
            }
            0
        }
        Response::Error { message } => {
            eprintln!("{}", block(&message));
            1
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Update settings are local files; the daemon isn't needed.
    if let Cmd::Updates { action } = &cli.command {
        let on = match action {
            None | Some(UpdatesCmd::Status) => None,
            Some(UpdatesCmd::On) => Some(true),
            Some(UpdatesCmd::Off) => Some(false),
        };
        return ExitCode::from(updates_cmd::run(on));
    }
    let socket = match cli.socket.map(Ok).unwrap_or_else(default_socket) {
        Ok(s) => s,
        Err(SocketPathError::NotFound) => {
            eprintln!("I couldn't find where the assistant listens. Use --socket to tell me.");
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    let req = match cli.command {
        Cmd::Ask { text } => Request::Ask { text: text.join(" ") },
        Cmd::Approve { id } => Request::Approve { id },
        Cmd::Decline { id } => Request::Decline { id },
        Cmd::Undo => Request::Undo,
        Cmd::EmptyStaging => Request::EmptyStaging,
        Cmd::DeviceOnly { state } => Request::SetDeviceOnly { on: matches!(state, OnOff::On) },
        Cmd::History => Request::History,
        Cmd::Tiers { action: None } => Request::Tiers,
        Cmd::Tiers { action: Some(TierCmd::Ok) } => Request::ClearSafeMode,
        Cmd::Updates { .. } => unreachable!("handled above"),
        Cmd::Tiers { action: Some(TierCmd::Set { action, tier }) } => {
            let Some(tier) = parse_tier(&tier) else {
                eprintln!("Pick one of: just_does_it, asks_first, off.");
                return ExitCode::from(1);
            };
            Request::SetTier { action, tier }
        }
    };
    match send(&socket, &req) {
        Ok(resp) => ExitCode::from(show(resp)),
        Err(msg) => {
            eprintln!("{}", strip_control(&msg, true));
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ago_at;

    #[test]
    fn history_age_formats_at_unit_boundaries() {
        let now = 1_000_000;
        for (seconds, expected) in [
            (0, "just now"),
            (59, "just now"),
            (60, "1 min ago"),
            (3599, "59 min ago"),
            (3600, "1 h ago"),
            (86_399, "23 h ago"),
            (86_400, "1 day ago"),
            (172_799, "1 day ago"),
            (172_800, "2 days ago"),
        ] {
            assert_eq!(ago_at(now - seconds, now), expected, "age in seconds: {seconds}");
        }
    }

    #[test]
    fn future_history_time_is_just_now() {
        assert_eq!(ago_at(1_000_001, 1_000_000), "just now");
    }
}
