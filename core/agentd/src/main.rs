//! agentd: serves the assistant over a Unix socket, one JSON line per message.

mod fake;

use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use clap::Parser;
use pikko_agent::ipc::{Request, Response};
use pikko_agent::paths::{SocketPathError, default_socket};
use pikko_agent::model::{
    DEFAULT_CLOUD_URL, DEFAULT_LOCAL_URL, ModelChooser, OpenAiCompatClient, SpendTracker,
};
use pikko_agent::secrets::{MemoryStore, SecretStore};
use pikko_agent::service::{Service, load_device_only};
use pikko_agent::tools::storage::{STAGING_KEEP_DAYS, purge_staging};
use pikko_agent::platform::Platform;
use pikko_agent::selfrestart::{self, ExeWatch, InFlight, should_restart};
use pikko_agent::updates::{self, GithubLatest, ProcessRunner, Updater, Version};
use pikko_agent::tools::{default_registry, registry_for};
use pikko_agent::undo::{load_file_snapshots, CommandRunner, FallbackUndo, SystemRunner, detect_undo_store};
use pikko_agent::{Executor, Policy};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

#[derive(Parser)]
#[command(name = "agentd", about = "The Pikko assistant")]
struct Args {
    /// Socket to listen on. Defaults to $XDG_RUNTIME_DIR/pikko/agentd.sock.
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Use pretend system tools and a pretend home folder (for tests).
    #[arg(long)]
    fake_system: bool,
    /// Never use the cloud.
    #[arg(long)]
    device_only: bool,
}

/// Settings that could redirect where requests go are honoured in debug builds only.
fn debug_env_or(name: &str, default: &str) -> String {
    if cfg!(debug_assertions) { env_or(name, default) } else { default.to_string() }
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

fn base_dir(var: &str, fallback: &str) -> PathBuf {
    if let Some(d) = std::env::var_os(var).filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("pikko");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join(fallback).join("pikko")
}

fn secret_store() -> Arc<dyn SecretStore> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(pikko_agent::secrets::KeyringStore)
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(pikko_agent::secrets::MacKeychainStore)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Arc::new(MemoryStore::default())
    }
}

/// The service, and the staging folder to tidy (if any).
fn build_service(args: &Args, socket: &Path) -> std::io::Result<(Service, Option<PathBuf>)> {
    let cap: f64 = env_or("PIKKO_MONTHLY_CAP_USD", "5").parse().unwrap_or(5.0);
    let local = Arc::new(OpenAiCompatClient::local(
        env_or("PIKKO_LOCAL_URL", DEFAULT_LOCAL_URL),
        &env_or("PIKKO_LOCAL_MODEL", "llama3.2:3b"),
    ));
    let cloud_url = debug_env_or("PIKKO_CLOUD_URL", DEFAULT_CLOUD_URL);
    let cloud_model = env_or("PIKKO_CLOUD_MODEL", "openrouter/auto");
    let fallback_price: f64 = env_or("PIKKO_FALLBACK_USD_PER_TOKEN", "0.00001")
        .parse()
        .unwrap_or(pikko_agent::model::DEFAULT_FALLBACK_USD_PER_TOKEN);

    if args.fake_system {
        let base = socket.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        let home = base.join("fake-home");
        let staging = base.join("staging");
        fake::seed_home(&home)?;
        let runner: Arc<dyn CommandRunner> = Arc::new(fake::FakeSystem);
        let fake_home = home.clone();
        let registry = registry_for(Platform::Linux, runner.clone(), staging.clone(), Some(home));
        let staging_for_history = staging.clone();
        // The pretend system answers in the Linux formats on every machine.
        let undo = FallbackUndo::new(staging)
            .with_platform(Platform::Linux)
            .with_runner(runner)
            .with_file_roots_fn(Arc::new(move || pikko_agent::tools::storage::cleanup_roots_for(Platform::Linux, &fake_home)));
        let chooser = ModelChooser::new(
            Arc::new(OpenAiCompatClient::local("http://127.0.0.1:1/v1".into(), "none")),
            cloud_url,
            cloud_model,
            Arc::new(MemoryStore::default()),
            Arc::new(SpendTracker::new(0.0)),
        );
        chooser.set_device_only(true);
        let executor = Executor::new(Policy::defaults(), registry, Box::new(undo));
        executor.load_history(load_file_snapshots(&staging_for_history));
        return Ok((
            Service {
                executor,
                chooser,
                policy_path: None,
                device_only_path: None,
            },
            None,
        ));
    }

    let config = base_dir("XDG_CONFIG_HOME", ".config");
    let data = base_dir("XDG_DATA_HOME", ".local/share");
    let policy_path = config.join("policy.toml");
    let (policy, notice) = pikko_agent::tier::load_policy(&policy_path);
    if let Some(n) = notice {
        eprintln!("{n}");
    }
    let staging = data.join("staging");
    let registry = default_registry(Arc::new(SystemRunner), staging.clone());
    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let roots: pikko_agent::undo::RootsFn = Arc::new(move || {
        home_dir.as_deref().map(pikko_agent::tools::storage::cleanup_roots).unwrap_or_default()
    });
    let undo = detect_undo_store(staging.clone(), roots);
    let chooser = ModelChooser::new(
        local,
        cloud_url,
        cloud_model,
        secret_store(),
        Arc::new(SpendTracker::with_file(cap, data.join("spend.json"))),
    );
    let chooser = chooser.with_fallback_price(fallback_price);
    let device_only_path = data.join("device_only");
    chooser.set_device_only(args.device_only || load_device_only(&device_only_path));
    let executor = Executor::new(policy, registry, undo);
    executor.load_history(load_file_snapshots(&staging));
    let service = Service {
        executor,
        chooser,
        policy_path: Some(policy_path),
        device_only_path: Some(device_only_path),
    };
    Ok((service, Some(staging)))
}

async fn serve_connection(service: Arc<Service>, in_flight: Arc<AtomicUsize>, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read.take(64 * 1024));
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        // In flight from the moment a full line arrives until the answer is
        // written, so a restart never cuts a reply short.
        let busy = InFlight::enter(&in_flight);
        let response = match serde_json::from_str::<Request>(line.trim()) {
            Ok(req) => service.handle(req).await,
            Err(_) => Response::Error { message: "I didn't understand that request.".into() },
        };
        let Ok(mut out) = serde_json::to_string(&response) else { return };
        out.push('\n');
        if write.write_all(out.as_bytes()).await.is_err() {
            return;
        }
        drop(busy);
        // Allow the next request on this connection its own byte budget.
        reader.get_mut().set_limit(64 * 1024);
    }
}

fn bind(socket: &Path) -> std::io::Result<UnixListener> {
    if let Some(dir) = socket.parent().filter(|d| !d.as_os_str().is_empty()) {
        // Only a folder this daemon creates is locked down; an existing one
        // (like /tmp) is never touched.
        let created = !dir.exists();
        std::fs::create_dir_all(dir)?;
        if created {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(socket) {
        // Only clear out an old socket, never some other kind of file.
        if !meta.file_type().is_socket() {
            return Err(std::io::Error::other("something else is already at the socket path"));
        }
        if std::os::unix::net::UnixStream::connect(socket).is_ok() {
            return Err(std::io::Error::other(
                "the assistant is already running, so I won't take over its socket",
            ));
        }
        std::fs::remove_file(socket)?;
    }
    let listener = bind_private(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Binds with a umask that leaves no group or other access, so the socket is
/// never even briefly wider than 0600.
fn bind_private(socket: &Path) -> std::io::Result<UnixListener> {
    // SAFETY: umask only changes this process's file creation mask.
    let old = unsafe { libc::umask(0o177) };
    let result = UnixListener::bind(socket);
    unsafe { libc::umask(old) };
    result
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    let args = Args::parse();
    let socket = match args.socket.clone().map(Ok).unwrap_or_else(default_socket) {
        Ok(s) => s,
        Err(SocketPathError::NotFound) => {
            eprintln!("I couldn't find where to listen. Use --socket to tell me.");
            return std::process::ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::from(1);
        }
    };
    let listener = match bind(&socket) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("I couldn't start listening: {e}");
            return std::process::ExitCode::from(1);
        }
    };

    let (service, staging) = match build_service(&args, &socket) {
        Ok((s, staging)) => (Arc::new(s), staging),
        Err(e) => {
            eprintln!("I couldn't get ready: {e}");
            return std::process::ExitCode::from(1);
        }
    };
    // Mac: agentd keeps the Homebrew install up to date (Ubuntu uses
    // unattended-upgrades instead).
    let upgrading = Arc::new(AtomicBool::new(false));
    if Platform::current() == Platform::Mac && !args.fake_system {
        start_mac_updater(upgrading.clone());
    }
    let in_flight = Arc::new(AtomicUsize::new(0));
    let mut exe_watch = ExeWatch::current();
    let check_ms: u64 = debug_env_or("PIKKO_RESTART_CHECK_MS", "")
        .parse()
        .unwrap_or(selfrestart::CHECK_EVERY.as_millis() as u64);
    let mut restart_check = tokio::time::interval(Duration::from_millis(check_ms.max(1)));
    let mut terminate =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal");
    // Removes moved-aside items older than a week, at start and then daily.
    let mut daily = tokio::time::interval(std::time::Duration::from_secs(24 * 3600));
    let mut exit = std::process::ExitCode::SUCCESS;
    loop {
        tokio::select! {
            _ = daily.tick() => {
                if let Some(dir) = staging.clone() {
                    tokio::task::spawn_blocking(move || {
                        let week = std::time::Duration::from_secs(STAGING_KEEP_DAYS * 86_400);
                        if let Err(e) = purge_staging(&dir, week) {
                            eprintln!("I couldn't tidy the recoverable area: {e}");
                        }
                    });
                }
            }
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    tokio::spawn(serve_connection(service.clone(), in_flight.clone(), stream));
                }
            }
            _ = restart_check.tick() => {
                let Some(watch) = exe_watch.as_mut() else { continue };
                let Some(replaced_for) = watch.replaced_for(Instant::now()) else { continue };
                if should_restart(
                    replaced_for,
                    in_flight.load(SeqCst),
                    service.executor.pending_count(),
                    upgrading.load(SeqCst),
                ) {
                    eprintln!("A new version of agentd was installed; restarting to use it.");
                    // Not 0, so even a unit with Restart=on-failure starts it again.
                    exit = std::process::ExitCode::from(selfrestart::RESTART_EXIT_CODE);
                    break;
                }
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate.recv() => break,
        }
    }
    let _ = std::fs::remove_file(&socket);
    exit
}

fn start_mac_updater(upgrading: Arc<AtomicBool>) {
    let (Some(settings), Some(status)) = (updates::settings_path(), updates::status_path()) else {
        eprintln!("Automatic updates are unavailable: I couldn't find the home folder.");
        return;
    };
    let Some(brew) = updates::find_brew(&|p: &Path| p.exists()) else {
        eprintln!("Automatic updates are off: Homebrew wasn't found.");
        return;
    };
    // Only an agentd that Homebrew installed updates itself through Homebrew.
    let exe = std::env::current_exe().ok();
    let from_brew = exe.iter().any(|e| {
        updates::installed_by_brew(e, &brew)
            || std::fs::canonicalize(e).is_ok_and(|c| updates::installed_by_brew(&c, &brew))
    });
    if !from_brew {
        eprintln!("Automatic updates are off: this agentd wasn't installed by Homebrew.");
        return;
    }
    let current = Version::current();
    let url = debug_env_or("PIKKO_RELEASES_URL", updates::LATEST_RELEASE_URL);
    let source = match GithubLatest::new(url, &current.to_string()) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("Automatic updates are unavailable: {e}");
            return;
        }
    };
    let updater = Updater {
        current,
        settings,
        status,
        source,
        runner: Arc::new(ProcessRunner),
        brew: Some(brew),
        upgrading,
    };
    tokio::spawn(updater.run_forever());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_socket_is_born_private_even_with_a_wide_open_umask() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s.sock");
        let before = unsafe { libc::umask(0) };
        let listener = bind_private(&socket).unwrap();
        let after = unsafe { libc::umask(before) };
        assert_eq!(after, 0, "the old umask is put back");
        let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        drop(listener);
    }
}
