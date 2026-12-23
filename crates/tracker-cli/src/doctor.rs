//! `tracker doctor`: checks the installation, sync and sharing, and says what
//! to fix. The checks that read only local files are in `tracker_app::doctor`;
//! those that need the sync client (secrets, relay, daemon) or the command
//! line's definition (shell completions) are here.
//! `checks` returns them in order without printing, for a later interactive
//! setup to reuse. Nothing here writes to the store, the configuration or the
//! relay's data, prompts, or migrates a store.

use tracker_app::doctor::{Check, Status, display_path};

use crate::{
    app::print_json,
    cli::DoctorArgs,
    output::{DoctorCheckJson, DoctorJson, ResultData},
};

/// The checks, in the order shown, and the relay addresses that `--redact`
/// hides.
pub struct Report {
    pub checks: Vec<Check>,
    relay_addresses: Vec<String>,
}

/// Runs every check. A failure in one is its own result; the others that do
/// not depend on it still run.
pub fn checks(offline: bool) -> Report {
    let mut checks = Vec::new();
    let local = tracker_app::doctor::local(&mut checks);
    #[cfg_attr(not(feature = "sync"), allow(unused_mut))]
    let mut relay_addresses = Vec::new();
    #[cfg(feature = "sync")]
    {
        if let Some(enrollment) = &local.enrollment {
            relay_addresses.push(enrollment.relay.clone());
        }
        if let Ok(url) = std::env::var("TRACKER_RELAY_URL") {
            relay_addresses.push(url);
        }
        tracker_app::doctor::sync(&local, &mut checks);
        let keys = sync_checks::secrets(&local, &mut checks);
        sync_checks::relay(&local, keys, offline, &mut checks);
        if let (Some(paths), Some(enrollment)) = (&local.paths, &local.enrollment)
            && enrollment.state == tracker_store::EnrollmentState::Enrolled
        {
            checks.push(crate::daemon::doctor_check(paths));
        }
        tracker_app::doctor::sync_health(
            &local,
            tracker_app::now_ms().unwrap_or_default(),
            &mut checks,
        );
        #[cfg(feature = "sharing")]
        {
            let waiting = if keys {
                sync_checks::waiting_for_keys(&local)
            } else {
                Vec::new()
            };
            tracker_app::doctor::sharing(&local, &waiting, &mut checks);
        }
    }
    #[cfg(not(feature = "sync"))]
    {
        let _ = (offline, local);
        checks.push(Check::skip("sync", "not in this build of tracker"));
    }
    completions(&mut checks);
    Report {
        checks,
        relay_addresses,
    }
}

pub fn command(args: DoctorArgs, json: bool) -> anyhow::Result<()> {
    let mut report = checks(args.offline);
    if args.redact {
        let hidden = hidden_addresses(&report.relay_addresses);
        for check in &mut report.checks {
            check.message = redact(&check.message, &hidden);
            check.fix = check.fix.as_deref().map(|fix| redact(fix, &hidden));
        }
    }
    let count = |status| {
        report
            .checks
            .iter()
            .filter(|check| check.status == status)
            .count()
    };
    let (failed, warnings, skipped) = (
        count(Status::Fail),
        count(Status::Warn),
        count(Status::Skip),
    );
    let commit = Some(env!("GIT_SHA")).filter(|sha| *sha != "unknown");
    if json {
        print_json(ResultData::Doctor(DoctorJson {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            commit: commit.map(str::to_owned),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            offline: args.offline,
            redacted: args.redact,
            checks: report
                .checks
                .iter()
                .map(|check| DoctorCheckJson {
                    area: check.area.to_owned(),
                    status: check.status.as_str().to_owned(),
                    message: check.message.clone(),
                    fix: check.fix.clone(),
                })
                .collect(),
            failed,
            warnings,
            skipped,
        }))?;
    } else {
        let version = match commit {
            Some(sha) => format!("{} ({sha})", env!("CARGO_PKG_VERSION")),
            None => env!("CARGO_PKG_VERSION").to_owned(),
        };
        outln!(
            "Tracker {version}, {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )?;
        for check in &report.checks {
            outln!(
                "{:<6}{:<16}{}",
                check.status.as_str(),
                check.area,
                check.message
            )?;
            if let Some(fix) = &check.fix {
                outln!("{:24}{fix}", "")?;
            }
        }
        outln!("{}", summary(failed, warnings))?;
    }
    if failed > 0 {
        // Exit code 1: a fault in Tracker's environment, which the report
        // above names.
        anyhow::bail!(
            "tracker doctor found {}",
            plural(failed, "problem", "problems")
        );
    }
    Ok(())
}

/// Whether the completion scripts saved where the user guide and `just
/// completions` put them are what this tracker generates. A script saved
/// before an upgrade lacks the commands added since, and nothing else says
/// so. Reads only; a script kept elsewhere is not looked for.
fn completions(checks: &mut Vec<Check>) {
    use clap_complete::Shell;
    const AREA: &str = "completions";
    let Some(home) = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(std::path::PathBuf::from)
    else {
        checks.push(Check::skip(AREA, "not checked: HOME is not set"));
        return;
    };
    // As XDG says, a relative value is ignored.
    let xdg = |name: &str, default: &str| {
        std::env::var_os(name)
            .map(std::path::PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home.join(default))
    };
    let places = [
        (Shell::Zsh, home.join(".zsh/completions/_tracker")),
        (Shell::Zsh, home.join(".zfunc/_tracker")),
        (
            Shell::Bash,
            xdg("XDG_DATA_HOME", ".local/share").join("bash-completion/completions/tracker"),
        ),
        (
            Shell::Fish,
            xdg("XDG_CONFIG_HOME", ".config").join("fish/completions/tracker.fish"),
        ),
    ];
    let mut found = false;
    for (shell, path) in places {
        let saved = match std::fs::read(&path) {
            Ok(saved) => saved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                found = true;
                checks.push(Check::warn(
                    AREA,
                    format!("cannot read {}: {error}", display_path(&path)),
                ));
                continue;
            }
        };
        found = true;
        let shown = display_path(&path);
        if saved == crate::app::completion_script(shell) {
            checks.push(Check::ok(AREA, format!("{shown} is up to date")));
        } else {
            let mut fix = format!("tracker completions {shell} > {shown}");
            if shell == Shell::Zsh {
                fix.push_str(", then start a new shell");
            }
            checks.push(
                Check::warn(
                    AREA,
                    format!("{shown} is out of date: new commands and options do not complete"),
                )
                .fix(fix),
            );
        }
    }
    if !found {
        checks.push(Check::skip(
            AREA,
            "no completion script in the usual places (user guide, Shell completions)",
        ));
    }
}

fn summary(failed: usize, warnings: usize) -> String {
    match (failed, warnings) {
        (0, 0) => "No problems found.".to_owned(),
        (0, _) => format!("{}.", plural(warnings, "warning", "warnings")),
        (_, 0) => format!("{}.", plural(failed, "problem", "problems")),
        _ => format!(
            "{}, {}.",
            plural(failed, "problem", "problems"),
            plural(warnings, "warning", "warnings")
        ),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

/// The relay's addresses as messages may spell them: in full, and as the
/// host with and without its port. Longest first, so a full address is
/// replaced before its host.
fn hidden_addresses(addresses: &[String]) -> Vec<String> {
    let mut hidden = Vec::new();
    for address in addresses {
        hidden.push(address.clone());
        let authority = address
            .split_once("://")
            .map_or(address.as_str(), |(_, rest)| rest)
            .trim_end_matches('/');
        hidden.push(authority.to_owned());
        if let Some((host, _port)) = authority.rsplit_once(':') {
            hidden.push(host.to_owned());
        }
    }
    hidden.retain(|text| !text.is_empty());
    hidden.sort_by_key(|text| std::cmp::Reverse(text.len()));
    hidden.dedup();
    hidden
}

/// `text` without the relay's address and with every share code replaced.
fn redact(text: &str, hidden: &[String]) -> String {
    let mut text = text.to_owned();
    for address in hidden {
        text = text.replace(address.as_str(), "<relay>");
    }
    const SHARE_CODE: &str = "tracker-share-";
    let mut redacted = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(start) = rest.find(SHARE_CODE) {
        redacted.push_str(&rest[..start]);
        redacted.push_str("<share code>");
        let code = &rest[start..];
        let end = code
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '…'))
            .unwrap_or(code.len());
        rest = &code[end..];
    }
    redacted.push_str(rest);
    redacted
}

#[cfg(feature = "sync")]
mod sync_checks {
    use std::time::Duration;

    use tracker_app::doctor::{Check, Local, display_path};
    use tracker_store::EnrollmentState;
    use tracker_sync::{
        HttpTransport, Origin, PROTOCOL_VERSION, SecretBackend, SecretStoreError, SyncError,
        check_sign_in, relay_info,
    };

    /// How long each request to the relay may take, connecting included.
    const RELAY_TIMEOUT: Duration = Duration::from_secs(5);

    /// Whether this store's device keys can be read, and are its own.
    /// Returns true when they are.
    pub(super) fn secrets(local: &Local, checks: &mut Vec<Check>) -> bool {
        const AREA: &str = "secrets";
        let (Some(paths), Some(enrollment)) = (&local.paths, &local.enrollment) else {
            return false;
        };
        let Ok(backend) = enrollment.secret_backend.parse::<SecretBackend>() else {
            checks.push(Check::fail(
                AREA,
                format!(
                    "the store records an unknown secret store, {:?}",
                    enrollment.secret_backend
                ),
            ));
            return false;
        };
        let place = match backend {
            SecretBackend::File => display_path(&paths.home().join("secrets")),
            SecretBackend::Os if cfg!(target_os = "macos") => "the Keychain".to_owned(),
            SecretBackend::Os => "the Secret Service".to_owned(),
        };
        let restore = "restore the data directory's secrets from a backup, or join the account again on a fresh store (user guide, Recovery)";
        match crate::sync::secret_store(paths, backend).load() {
            Ok(Some(secrets)) if secrets.device.public() == enrollment.device_key => {
                checks.push(Check::ok(AREA, format!("device keys readable in {place}")));
                true
            }
            Ok(Some(_)) => {
                checks.push(
                    Check::fail(
                        AREA,
                        format!("the device keys in {place} belong to another enrollment"),
                    )
                    .fix(restore),
                );
                false
            }
            Ok(None) => {
                checks.push(Check::fail(AREA, format!("no device keys in {place}")).fix(restore));
                false
            }
            Err(error) => {
                let fix = match &error {
                    SecretStoreError::Insecure(_) => {
                        "the directory must be yours with mode 700, and the key file yours with mode 600"
                    }
                    SecretStoreError::Unavailable(_) => {
                        "unlock the credential store, or start it, then run tracker doctor again"
                    }
                    _ => restore,
                };
                checks.push(Check::fail(AREA, format!("{place}: {error}")).fix(fix));
                false
            }
        }
    }

    /// The shared projects that lack the new key after a removal, as the
    /// keyring this device last synced shows them. It reads the keyring with
    /// the device keys and never contacts the relay; empty if it cannot, as
    /// while a sync runs.
    #[cfg(feature = "sharing")]
    pub(super) fn waiting_for_keys(local: &Local) -> Vec<tracker_core::ProjectId> {
        let (Some(paths), Some(enrollment)) = (&local.paths, &local.enrollment) else {
            return Vec::new();
        };
        if enrollment.state != EnrollmentState::Enrolled {
            return Vec::new();
        }
        let Ok(Some(mut store)) = tracker_store::Store::peek(paths.database()) else {
            return Vec::new();
        };
        let Ok(origin) = enrollment.relay.parse::<Origin>() else {
            return Vec::new();
        };
        let Ok(transport) = HttpTransport::with_timeout(origin.as_str(), RELAY_TIMEOUT) else {
            return Vec::new();
        };
        let backend = enrollment
            .secret_backend
            .parse::<SecretBackend>()
            .unwrap_or(SecretBackend::File);
        let secrets = crate::sync::secret_store(paths, backend);
        tracker_sync::SyncEngine::open(&mut store, &transport, secrets.as_ref())
            .and_then(|engine| engine.waiting_for_keys())
            .unwrap_or_default()
    }

    /// Whether the relay answers, over a trusted connection, in this
    /// version's protocol, with sharing if the store needs it, and whether
    /// it accepts this device's sign-in.
    pub(super) fn relay(local: &Local, keys: bool, offline: bool, checks: &mut Vec<Check>) {
        let (Some(store), Some(enrollment)) = (&local.store, &local.enrollment) else {
            return;
        };
        if enrollment.state == EnrollmentState::Disabled {
            return;
        }
        if offline {
            checks.push(Check::skip("relay", "not checked: --offline"));
            return;
        }
        let relay = &enrollment.relay;
        let Ok(origin) = relay.parse::<Origin>() else {
            checks.push(Check::fail(
                "relay",
                format!("the store records an invalid relay origin, {relay:?}"),
            ));
            return;
        };
        let url = std::env::var("TRACKER_RELAY_URL").unwrap_or_else(|_| origin.as_str().to_owned());
        let transport = match HttpTransport::with_timeout(&url, RELAY_TIMEOUT) {
            Ok(transport) => transport,
            Err(error) => {
                checks.push(Check::fail("relay", format!("{url}: {error}")));
                return;
            }
        };
        let info = match relay_info(&transport) {
            Ok(info) => info,
            Err(error) => {
                checks.push(match error {
                    SyncError::Offline(detail) => {
                        Check::fail("relay", format!("{relay} does not answer: {detail}"))
                            .fix("check the network, and that the relay is running")
                    }
                    SyncError::Connection(detail) => Check::fail(
                        "relay",
                        format!("cannot connect securely to {relay}: {detail}"),
                    )
                    .fix("if its certificate is not trusted, add the authority that signed it to this system's trusted certificates"),
                    error => Check::fail("relay", format!("{relay}: {error}")),
                });
                return;
            }
        };
        let shared = store
            .shared_projects()
            .is_ok_and(|projects| !projects.is_empty());
        let connection = if url.starts_with("https://") {
            "over HTTPS with a trusted certificate"
        } else {
            "over plain HTTP, through TRACKER_RELAY_URL"
        };
        let sharing = if info.sharing {
            "serves sharing"
        } else {
            "does not serve sharing"
        };
        let message =
            format!("{relay} answers {connection}; protocol {PROTOCOL_VERSION}; {sharing}");
        if !info.versions.contains(&PROTOCOL_VERSION) {
            let versions: Vec<String> = info.versions.iter().map(ToString::to_string).collect();
            checks.push(
                Check::fail(
                    "relay",
                    format!(
                        "{relay} speaks protocol {}, and this tracker speaks {PROTOCOL_VERSION}",
                        versions.join(", ")
                    ),
                )
                .fix("upgrade whichever is older, tracker or the relay"),
            );
            return;
        }
        if shared && !info.sharing {
            checks.push(Check::fail("relay", message).fix(
                "this store has shared projects; ask whoever runs the relay to turn sharing on",
            ));
        } else {
            checks.push(Check::ok("relay", message));
        }

        if enrollment.state != EnrollmentState::Enrolled {
            return;
        }
        if !keys {
            checks.push(Check::skip(
                "sign-in",
                "not checked: the device keys cannot be used",
            ));
            return;
        }
        let Some(paths) = &local.paths else {
            return;
        };
        let backend = enrollment
            .secret_backend
            .parse::<SecretBackend>()
            .unwrap_or(SecretBackend::File);
        let secrets = crate::sync::secret_store(paths, backend);
        checks.push(match check_sign_in(store, &transport, secrets.as_ref()) {
            Ok(()) => Check::ok("sign-in", "the relay accepts this device"),
            Err(SyncError::SignInRefused { request_id, .. }) => Check::fail(
                "sign-in",
                format!(
                    "the relay refused this device's sign-in{}",
                    request_id
                        .map(|id| format!(" (relay request {id})"))
                        .unwrap_or_default()
                ),
            )
            .fix("tracker sync repair; if that is refused too, ask whoever runs the relay to check its origin"),
            Err(SyncError::Offline(detail)) => Check::fail(
                "sign-in",
                format!("{relay} stopped answering: {detail}"),
            ),
            Err(error) => Check::fail("sign-in", error.to_string()),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_hides_the_relay_and_share_codes() {
        let hidden = hidden_addresses(&[
            "https://relay.example:8443".to_owned(),
            "http://127.0.0.1:9000".to_owned(),
        ]);
        assert_eq!(
            redact(
                "https://relay.example:8443 answers; relay.example refused; 127.0.0.1:9000 too",
                &hidden
            ),
            "<relay> answers; <relay> refused; <relay> too"
        );
        assert_eq!(
            redact(
                "from tracker-share-1-4k2m9-a7c3d… and tracker-share-1-x7q.",
                &[]
            ),
            "from <share code> and <share code>."
        );
    }

    #[test]
    fn the_summary_counts_problems_and_warnings() {
        assert_eq!(summary(0, 0), "No problems found.");
        assert_eq!(summary(1, 0), "1 problem.");
        assert_eq!(summary(0, 2), "2 warnings.");
        assert_eq!(summary(2, 1), "2 problems, 1 warning.");
    }
}
