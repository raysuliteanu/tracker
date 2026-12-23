//! `tracker daemon`: the background sync process and its lifecycle (§8.5).

use std::{
    fs::OpenOptions,
    os::unix::{fs::OpenOptionsExt as _, process::CommandExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, atomic::AtomicBool, mpsc},
    time::{Duration, Instant},
};

use anyhow::Context as _;
use tracker_store::StorePaths;
use tracker_sync::{
    DaemonLock, DaemonSettings, IpcServer, Wake, ask_daemon_to_stop, daemon_pid, daemon_version,
    run_daemon_with_wake, signal_daemon_stop, wake_daemon,
};

use crate::{
    app::print_json,
    cli::DaemonCommand,
    context::Context,
    error::AppError,
    output::ResultData,
    sync::{enrolled, recorded, transport},
};

/// How long start and stop wait for the daemon to take or release its lock.
const WAIT: Duration = Duration::from_secs(5);
const LAUNCHD_LABEL: &str = "dev.tracker.daemon";
const SYSTEMD_UNIT: &str = "tracker-daemon.service";

pub fn command(command: DaemonCommand, json: bool) -> anyhow::Result<()> {
    let paths = StorePaths::discover().context("discover Tracker paths")?;
    match command {
        DaemonCommand::Run => run(&paths),
        DaemonCommand::Start => {
            let pid = start(&paths)?;
            report(json, format!("started the daemon (pid {pid})"))
        }
        DaemonCommand::Stop => {
            let message = match stop(&paths)? {
                Some(pid) => format!("stopped the daemon (pid {pid})"),
                None => "the daemon is not running".to_owned(),
            };
            report(json, message)
        }
        DaemonCommand::Restart => {
            stop(&paths)?;
            let pid = start(&paths)?;
            report(json, format!("restarted the daemon (pid {pid})"))
        }
        DaemonCommand::Status => {
            let pid = daemon_pid(&paths.database())?;
            let running_version = pid.and_then(|_| daemon_version(&socket(&paths.database())));
            if json {
                return print_json(ResultData::DaemonStatus {
                    running: pid.is_some(),
                    pid,
                    version: running_version,
                });
            }
            let Some(pid) = pid else {
                outln!("the daemon is not running")?;
                return Ok(());
            };
            match running_version {
                Some(theirs) if theirs == version() => {
                    outln!(
                        "the daemon is running (pid {pid}, version {})",
                        display_version(&theirs)
                    )?;
                }
                Some(theirs) => {
                    outln!(
                        "the daemon is running (pid {pid}, version {})",
                        display_version(&theirs)
                    )?;
                    outln!(
                        "this tracker is {}; the daemon updates on the next change, or run tracker daemon restart",
                        display_version(&version())
                    )?;
                }
                None => {
                    outln!(
                        "the daemon is running (pid {pid}), from a version too old to report it; run tracker daemon restart"
                    )?;
                }
            }
            Ok(())
        }
        DaemonCommand::Install => install(&paths, json),
    }
}

/// Restarts the daemon if it is running, as after moving to another relay.
pub(crate) fn restart_if_running(paths: &StorePaths) -> anyhow::Result<()> {
    if stop(paths)?.is_some() {
        start(paths)?;
    }
    Ok(())
}

fn report(json: bool, message: String) -> anyhow::Result<()> {
    if json {
        return print_json(ResultData::Message {
            message,
            repair: None,
        });
    }
    outln!("{message}")?;
    Ok(())
}

/// The version a daemon and CLI compare, including the commit, so a rebuilt
/// binary replaces a running daemon.
fn version() -> String {
    format!("{}+{}", env!("CARGO_PKG_VERSION"), env!("GIT_SHA"))
}

/// `0.1.0+3da64d5` as `tracker version` shows it: `0.1.0 (3da64d5)`, or
/// just the number when the build had no commit.
fn display_version(version: &str) -> String {
    match version.split_once('+') {
        Some((number, sha)) if sha != "unknown" => format!("{number} ({sha})"),
        Some((number, _)) => number.to_owned(),
        None => version.to_owned(),
    }
}

fn socket(database: &Path) -> PathBuf {
    let mut path = database.as_os_str().to_owned();
    path.push(".daemon.sock");
    PathBuf::from(path)
}

/// Wakes the daemon after a write, so the change syncs at once. If none is
/// running and sync is enabled, or one of another version is stopping, a new
/// one is started without waiting for it. `TRACKER_DAEMON=off` prevents
/// starting one. Nothing here can fail the command or hold it up (S-12).
pub(crate) fn nudge(database: &Path, sync_enabled: bool) {
    let start = match wake_daemon(&socket(database), &version()) {
        Wake::Woken => false,
        Wake::Replace => true,
        Wake::NotRunning => sync_enabled,
    };
    let allowed = std::env::var("TRACKER_DAEMON").map_or(true, |value| value != "off");
    if start && allowed {
        let _ = spawn_run(database.parent().unwrap_or(Path::new(".")));
    }
}

/// Starts `tracker daemon run` detached, logging to `daemon.log` in `home`.
fn spawn_run(home: &Path) -> anyhow::Result<std::process::Child> {
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(home.join("daemon.log"))
        .context("open the daemon log")?;
    Command::new(tracker_binary()?)
        .args(["daemon", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        // Its own process group, so the terminal's signals do not reach it.
        .process_group(0)
        .spawn()
        .context("start the daemon")
}

/// The `tracker` binary, which runs the daemon. From `tracker-tui`, that is
/// the `tracker` installed beside it.
fn tracker_binary() -> anyhow::Result<PathBuf> {
    let current = std::env::current_exe().context("find the tracker binary")?;
    if current
        .file_stem()
        .is_some_and(|name| name == "tracker-tui")
    {
        return Ok(current.with_file_name("tracker"));
    }
    Ok(current)
}

/// Runs the sync loop until stopped. It ends by itself if sync is disabled,
/// or when a CLI of another version asks to replace it.
fn run(paths: &StorePaths) -> anyhow::Result<()> {
    // A daemon being replaced may still be exiting, so wait a moment for it.
    let deadline = Instant::now() + WAIT;
    let _lock = loop {
        if let Some(lock) = DaemonLock::acquire(&paths.database())? {
            break lock;
        }
        if Instant::now() > deadline {
            // Not an error, so a service manager does not keep restarting it.
            errln!("the daemon is already running");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // Debug builds only: a test stands in for a slow start (TRK-151).
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("TRACKER_DAEMON_TEST_DELAY_MS")
        .ok()
        .and_then(|value| value.parse().ok())
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
    let mut context = Context::open()?;
    let enrollment = enrolled(&context)?;
    let (origin, secrets) = recorded(paths, &enrollment)?;
    let transport = transport(&origin)?;
    let config = crate::config::Config::load(paths)?;
    let settings = DaemonSettings::new(
        Duration::from_secs(u64::from(config.sync_poll_seconds())),
        config.name.clone(),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let (wake, woken) = mpsc::channel();
    let listening = IpcServer::listen(
        &socket(&paths.database()),
        &version(),
        wake,
        Arc::clone(&stop),
    );
    let _socket = match listening {
        Ok(socket) => socket,
        Err(error) => {
            // Without a socket the daemon cannot be woken or replaced, so it
            // runs one sync, as a short-lived worker, and exits (M2-E.6).
            errln!("cannot listen for wake-ups ({error}); syncing once instead");
            let now = crate::context::now_ms()?;
            let mut random = tracker_sync::OsRandom;
            return tracker_sync::sync_once(
                &mut context.store,
                &transport,
                secrets.as_ref(),
                &mut random,
                now,
                config.name.as_deref(),
            )
            .map(|_| ())
            .context("sync once");
        }
    };
    run_daemon_with_wake(
        &mut context.store,
        &transport,
        secrets.as_ref(),
        &settings,
        &stop,
        &woken,
        |result| {
            if let Err(error) = result {
                errln!("sync failed: {error}");
            }
        },
    )
    .context("run the sync daemon")
}

/// Starts `tracker daemon run` detached, and waits until it holds its lock
/// and answers on its socket, so a status right after sees all of it.
fn start(paths: &StorePaths) -> anyhow::Result<u32> {
    {
        let context = Context::open()?;
        enrolled(&context)?;
    }
    if let Some(pid) = daemon_pid(&paths.database())? {
        return Err(
            AppError::conflict(format!("the daemon is already running (pid {pid})")).into(),
        );
    }
    let mut child = spawn_run(paths.home())?;
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(pid) = daemon_pid(&paths.database())?
            && daemon_version(&socket(&paths.database())).is_some()
        {
            return Ok(pid);
        }
        if let Some(status) = child.try_wait()? {
            anyhow::bail!(
                "the daemon exited at once ({status}); see {}",
                paths.home().join("daemon.log").display()
            );
        }
        if Instant::now() > deadline {
            anyhow::bail!("the daemon did not start within {} seconds", WAIT.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Stops the daemon and waits for it to exit. Returns its pid, if it ran.
fn stop(paths: &StorePaths) -> anyhow::Result<Option<u32>> {
    let Some(pid) = daemon_pid(&paths.database())? else {
        return Ok(None);
    };
    // Ask first, so the daemon finishes its sync and removes its socket; a
    // daemon that does not answer is sent SIGTERM, which is also safe.
    if !ask_daemon_to_stop(&socket(&paths.database())) {
        signal_daemon_stop(pid)?;
    }
    let deadline = Instant::now() + WAIT;
    while daemon_pid(&paths.database())?.is_some() {
        if Instant::now() > deadline {
            anyhow::bail!(
                "the daemon (pid {pid}) did not stop within {} seconds",
                WAIT.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(Some(pid))
}

/// Writes the user service that starts the daemon at login. Loading it is
/// left to the user, with the command printed.
fn install(paths: &StorePaths, json: bool) -> anyhow::Result<()> {
    let exe = std::env::current_exe().context("find the tracker binary")?;
    let environment = service_environment(paths);
    let path = service_file()?;
    let (contents, load) = if cfg!(target_os = "macos") {
        let load = format!("launchctl bootstrap gui/$(id -u) {}", path.display());
        (launchd_agent(&exe, &environment, paths), load)
    } else {
        let load = format!("systemctl --user enable --now {SYSTEMD_UNIT}");
        (systemd_unit(&exe, &environment), load)
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context("create the service directory")?;
    }
    std::fs::write(&path, contents).context("write the service file")?;
    let message = format!("wrote {}; load it with: {load}", path.display());
    report(json, message)
}

/// Where `install` writes the launchd agent (macOS) or systemd user unit.
fn service_file() -> anyhow::Result<PathBuf> {
    let user_home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    Ok(if cfg!(target_os = "macos") {
        user_home
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map_or_else(|| user_home.join(".config"), PathBuf::from)
            .join("systemd/user")
            .join(SYSTEMD_UNIT)
    })
}

/// `tracker doctor`'s daemon check: running, of this version, and set to
/// start at login. Whether the service manager has loaded the service file
/// is not checked, only that it exists. Never starts anything, and creates
/// no lock file.
pub(crate) fn doctor_check(paths: &StorePaths) -> tracker_app::doctor::Check {
    use tracker_app::doctor::Check;

    const AREA: &str = "daemon";
    let database = paths.database();
    let mut lock = database.as_os_str().to_owned();
    lock.push(".daemon-lock");
    // daemon_pid creates the lock file if it is missing.
    let pid = if Path::new(&lock).exists() {
        match daemon_pid(&database) {
            Ok(pid) => pid,
            Err(error) => {
                return Check::fail(AREA, format!("cannot tell whether it runs: {error}"));
            }
        }
    } else {
        None
    };
    let installed = service_file().is_ok_and(|path| path.exists());
    let at_login = if installed {
        "starts at login"
    } else {
        "not set to start at login"
    };
    let Some(pid) = pid else {
        let check = Check::warn(
            AREA,
            format!("not running; {at_login}; the next change starts it"),
        );
        return if installed {
            check.fix("tracker daemon start")
        } else {
            check.fix("tracker daemon start, and tracker daemon install to start it at login")
        };
    };
    let check = match daemon_version(&socket(&database)) {
        Some(theirs) if theirs == version() => Check::ok(
            AREA,
            format!("running (pid {pid}), this version; {at_login}"),
        ),
        Some(theirs) => Check::warn(
            AREA,
            format!(
                "running version {} (pid {pid}), not this one ({})",
                display_version(&theirs),
                display_version(&version())
            ),
        )
        .fix("tracker daemon restart"),
        None => Check::warn(
            AREA,
            format!("running (pid {pid}), from a version too old to report it"),
        )
        .fix("tracker daemon restart"),
    };
    if installed || check.fix.is_some() {
        check
    } else {
        Check::warn(AREA, check.message).fix("tracker daemon install")
    }
}

/// The variables that locate the store, for a service that does not get the
/// user's shell environment. Without them the daemon could open another store.
fn service_environment(paths: &StorePaths) -> Vec<(&'static str, String)> {
    if std::env::var_os("TRACKER_HOME").is_some() {
        return vec![("TRACKER_HOME", paths.home().display().to_string())];
    }
    ["XDG_CONFIG_HOME", "XDG_DATA_HOME"]
        .into_iter()
        .filter_map(|name| {
            let value = std::env::var_os(name)?;
            Some((name, PathBuf::from(value).display().to_string()))
        })
        .collect()
}

fn launchd_agent(exe: &Path, environment: &[(&str, String)], paths: &StorePaths) -> String {
    let environment = if environment.is_empty() {
        String::new()
    } else {
        let entries: String = environment
            .iter()
            .map(|(name, value)| {
                format!(
                    "    <key>{name}</key>\n    <string>{}</string>\n",
                    xml(value)
                )
            })
            .collect();
        format!("  <key>EnvironmentVariables</key>\n  <dict>\n{entries}  </dict>\n")
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>daemon</string>
    <string>run</string>
  </array>
{environment}  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        xml(&exe.display().to_string()),
        xml(&paths.home().join("daemon.log").display().to_string())
    )
}

fn systemd_unit(exe: &Path, environment: &[(&str, String)]) -> String {
    let environment: String = environment
        .iter()
        .map(|(name, value)| format!("Environment=\"{name}={value}\"\n"))
        .collect();
    format!(
        "[Unit]\nDescription=Tracker sync daemon\n\n[Service]\nExecStart=\"{}\" daemon run\n{environment}Restart=on-failure\n\n[Install]\nWantedBy=default.target\n",
        exe.display()
    )
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
