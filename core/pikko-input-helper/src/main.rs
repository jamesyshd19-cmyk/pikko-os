//! pikko-input-helper: the only Pikko process that sees the screen and sends
//! mouse and keyboard input. agentd starts it as its own child and talks to
//! it over a socket pair passed as fd 3; it exits when agentd closes it.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

mod logic;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod selftest;
#[cfg(target_os = "macos")]
mod server;
mod walk;

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("Computer control on this system comes later.");
}

#[cfg(target_os = "macos")]
const USAGE: &str = "I'm started by the Pikko service (agentd), not by hand. \
To check permissions and screens, run: pikko-input-helper --selftest";

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--fd", n] => match n.parse().ok().and_then(server::take_socket) {
            Some(stream) => serve(stream),
            None => {
                eprintln!("{USAGE}");
                std::process::ExitCode::from(2)
            }
        },
        ["--selftest"] => selftest::run(),
        ["--help" | "-h"] => {
            println!("{USAGE}");
            std::process::ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::ExitCode::from(2)
        }
    }
}

/// Reads `~/.config/pikko/never-show.toml` on top of the built-in list.
#[cfg(target_os = "macos")]
fn load_never_show() -> Result<pikko_agent::computer::NeverShow, String> {
    use pikko_agent::computer::NeverShow;
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
        return Ok(NeverShow::default());
    };
    let path = std::path::PathBuf::from(home).join(".config/pikko/never-show.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => NeverShow::from_toml(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(NeverShow::default()),
        Err(_) => Err("I couldn't read the never-show list.".into()),
    }
}

#[cfg(target_os = "macos")]
fn serve(stream: std::os::unix::net::UnixStream) -> std::process::ExitCode {
    // A broken never-show list stops the helper: guessing could show a hidden app.
    let never_show = match load_never_show() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("{e} Fix ~/.config/pikko/never-show.toml and start me again.");
            return std::process::ExitCode::from(1);
        }
    };
    let helper = mac::MacHelper::new(never_show);
    // agentd is served from a second thread; the main thread is left to macOS
    // (dispatch_main) so callbacks aimed at the main queue still run.
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("I couldn't start: {e}");
                std::process::exit(1);
            }
        };
        runtime.block_on(server::run(stream, &helper));
        // agentd closed its end or went away: nothing more to do.
        std::process::exit(0);
    });
    unsafe extern "C" {
        /// Parks the main thread serving the main dispatch queue; never returns.
        fn dispatch_main() -> !;
    }
    // SAFETY: called once, from the main thread, which has nothing else to do.
    unsafe { dispatch_main() }
}
