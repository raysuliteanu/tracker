//! `tracker daemon`: the background sync process and its lifecycle (§8.5).

use std::{
    fs::OpenOptions,
    os::unix::{fs::OpenOptionsExt as _, process::CommandExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use tracker_store::StorePaths;
use tracker_sync::{DaemonLock, DaemonSettings, daemon_pid, run_daemon, signal_daemon_stop};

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
            if json {
                return print_json(ResultData::DaemonStatus {
                    running: pid.is_some(),
                    pid,
                });
            }
            match pid {
                Some(pid) => println!("the daemon is running (pid {pid})"),
                None => println!("the daemon is not running"),
            }
            Ok(())
        }
        DaemonCommand::Install => install(&paths, json),
    }
}

fn report(json: bool, message: String) -> anyhow::Result<()> {
    if json {
        return print_json(ResultData::Message { message });
    }
    println!("{message}");
    Ok(())
}

/// Runs the sync loop until stopped. It ends by itself if sync is disabled.
fn run(paths: &StorePaths) -> anyhow::Result<()> {
    let Some(_lock) = DaemonLock::acquire(&paths.database())? else {
        // Not an error, so a service manager does not keep restarting it.
        eprintln!("the daemon is already running");
        return Ok(());
    };
    let mut context = Context::open()?;
    let enrollment = enrolled(&context)?;
    let (origin, secrets) = recorded(paths, &enrollment)?;
    let transport = transport(&origin)?;
    let poll = crate::config::Config::load(paths)?.sync_poll_seconds();
    let settings = DaemonSettings::new(Duration::from_secs(u64::from(poll)));
    run_daemon(
        &mut context.store,
        &transport,
        secrets.as_ref(),
        &settings,
        &AtomicBool::new(false),
        |result| {
            if let Err(error) = result {
                eprintln!("sync failed: {error}");
            }
        },
    )
    .context("run the sync daemon")
}

/// Starts `tracker daemon run` detached, and waits until it holds its lock.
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
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(paths.home().join("daemon.log"))
        .context("open the daemon log")?;
    let mut child = Command::new(std::env::current_exe().context("find the tracker binary")?)
        .args(["daemon", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        // Its own process group, so the terminal's signals do not reach it.
        .process_group(0)
        .spawn()
        .context("start the daemon")?;
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(pid) = daemon_pid(&paths.database())? {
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
    signal_daemon_stop(pid)?;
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
    let tracker_home = std::env::var_os("TRACKER_HOME").map(|_| paths.home().to_owned());
    let user_home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let (path, contents, load) = if cfg!(target_os = "macos") {
        let path = user_home
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        let load = format!("launchctl bootstrap gui/$(id -u) {}", path.display());
        (
            path,
            launchd_agent(&exe, tracker_home.as_deref(), paths),
            load,
        )
    } else {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map_or_else(|| user_home.join(".config"), PathBuf::from);
        let path = config.join("systemd/user").join(SYSTEMD_UNIT);
        let load = format!("systemctl --user enable --now {SYSTEMD_UNIT}");
        (path, systemd_unit(&exe, tracker_home.as_deref()), load)
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context("create the service directory")?;
    }
    std::fs::write(&path, contents).context("write the service file")?;
    let message = format!("wrote {}; load it with: {load}", path.display());
    report(json, message)
}

fn launchd_agent(exe: &Path, tracker_home: Option<&Path>, paths: &StorePaths) -> String {
    let environment = tracker_home.map_or_else(String::new, |home| {
        format!(
            "  <key>EnvironmentVariables</key>\n  <dict>\n    <key>TRACKER_HOME</key>\n    <string>{}</string>\n  </dict>\n",
            xml(&home.display().to_string())
        )
    });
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

fn systemd_unit(exe: &Path, tracker_home: Option<&Path>) -> String {
    let environment = tracker_home.map_or_else(String::new, |home| {
        format!("Environment=\"TRACKER_HOME={}\"\n", home.display())
    });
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
