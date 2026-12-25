//! Server settings from environment variables.

#![allow(clippy::expect_used)]

use std::collections::HashMap;

use tracker_server::{Command, Database, ProxyNetwork, Settings};

fn parse(vars: &[(&str, &str)], args: &[&str]) -> Result<Settings, String> {
    let vars: HashMap<String, String> = vars
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    Settings::from_env(
        |name| vars.get(name).cloned(),
        args.iter().map(|arg| (*arg).to_owned()),
    )
}

const ORIGIN: (&str, &str) = ("TRACKER_SERVER_ORIGIN", "https://relay.example");

#[test]
fn defaults_serve_sqlite_on_localhost() {
    let settings = parse(&[ORIGIN], &[]).expect("settings");

    assert_eq!(settings.command, Command::Serve);
    assert_eq!(settings.address, "127.0.0.1:8080");
    assert_eq!(
        settings.database,
        Database::Sqlite("tracker-server.sqlite3".into())
    );
    assert!(!settings.config.invite_required);
    assert!(settings.config.trusted_proxies.is_empty());
    assert!(settings.config.sharing, "every sharing route is served");
    assert!(settings.config.removal, "and removal is enforced");
    assert!(
        settings.config.device_list,
        "and device lists are kept, so a device can be removed"
    );
    assert_eq!(settings.config.sharing_limits.max_cut_digests, 262_144);
}

#[test]
fn every_setting_can_be_given() {
    let settings = parse(
        &[
            ORIGIN,
            ("TRACKER_SERVER_ADDRESS", "0.0.0.0:9000"),
            (
                "TRACKER_SERVER_DATABASE",
                "postgresql://relay:secret@db:5432/relay",
            ),
            ("TRACKER_SERVER_INVITE_REQUIRED", "1"),
            ("TRACKER_SERVER_TRUSTED_PROXIES", "10.0.0.0/8, fd00::1"),
            ("TRACKER_SERVER_MAX_OP_BYTES", "131072"),
            ("TRACKER_SERVER_MAX_PROJECT_BYTES", "1048576"),
            ("TRACKER_SERVER_MAX_CUT_DIGESTS", "1048576"),
        ],
        &["serve"],
    )
    .expect("settings");

    assert_eq!(settings.address, "0.0.0.0:9000");
    assert!(matches!(settings.database, Database::Postgres(_)));
    assert!(settings.config.invite_required);
    assert_eq!(settings.config.trusted_proxies.len(), 2);
    assert_eq!(settings.config.max_ciphertext_bytes, 131_072);
    assert_eq!(settings.config.sharing_limits.max_project_bytes, 1_048_576);
    assert_eq!(settings.config.sharing_limits.max_cut_digests, 1_048_576);
}

#[test]
fn the_command_adds_an_invite() {
    let settings = parse(&[ORIGIN], &["add-invite"]).expect("settings");

    assert_eq!(settings.command, Command::AddInvite);
}

#[test]
fn bad_settings_are_named() {
    for (vars, args, named) in [
        (vec![], vec![], "TRACKER_SERVER_ORIGIN"),
        (
            vec![("TRACKER_SERVER_ORIGIN", "http://relay.example")],
            vec![],
            "TRACKER_SERVER_ORIGIN",
        ),
        (
            vec![ORIGIN, ("TRACKER_SERVER_INVITE_REQUIRED", "yes")],
            vec![],
            "TRACKER_SERVER_INVITE_REQUIRED",
        ),
        (
            vec![ORIGIN, ("TRACKER_SERVER_TRUSTED_PROXIES", "10.0.0.0/33")],
            vec![],
            "TRACKER_SERVER_TRUSTED_PROXIES",
        ),
        (
            vec![ORIGIN, ("TRACKER_SERVER_DATABASE", "postgresql://[bad")],
            vec![],
            "TRACKER_SERVER_DATABASE",
        ),
        (vec![ORIGIN], vec!["frobnicate"], "frobnicate"),
        // Below the default, ops that clients accept could not be sent.
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_OP_BYTES", "65535")],
            vec![],
            "TRACKER_SERVER_MAX_OP_BYTES",
        ),
        // Above the batch limit, an op could never be sent at all.
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_OP_BYTES", "1048577")],
            vec![],
            "TRACKER_SERVER_MAX_OP_BYTES",
        ),
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_OP_BYTES", "64k")],
            vec![],
            "TRACKER_SERVER_MAX_OP_BYTES",
        ),
        // Below one batch, a push could be refused however empty the project.
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_PROJECT_BYTES", "1048575")],
            vec![],
            "TRACKER_SERVER_MAX_PROJECT_BYTES",
        ),
        // At the account quota, members could use up the owner's storage.
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_PROJECT_BYTES", "1073741824")],
            vec![],
            "TRACKER_SERVER_MAX_PROJECT_BYTES",
        ),
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_PROJECT_BYTES", "256M")],
            vec![],
            "TRACKER_SERVER_MAX_PROJECT_BYTES",
        ),
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_CUT_DIGESTS", "1023")],
            vec![],
            "TRACKER_SERVER_MAX_CUT_DIGESTS",
        ),
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_CUT_DIGESTS", "4194305")],
            vec![],
            "TRACKER_SERVER_MAX_CUT_DIGESTS",
        ),
        (
            vec![ORIGIN, ("TRACKER_SERVER_MAX_CUT_DIGESTS", "lots")],
            vec![],
            "TRACKER_SERVER_MAX_CUT_DIGESTS",
        ),
    ] {
        let error = parse(&vars, &args).expect_err("bad settings");
        assert!(error.contains(named), "{error}");
    }
}

#[test]
fn a_proxy_network_matches_its_addresses() {
    let network: ProxyNetwork = "10.1.0.0/16".parse().expect("network");
    assert!(network.contains("10.1.200.3".parse().expect("address")));
    assert!(!network.contains("10.2.0.1".parse().expect("address")));
    assert!(!network.contains("::ffff:10.1.0.1".parse().expect("address")));

    let single: ProxyNetwork = "fd00::1".parse().expect("address");
    assert!(single.contains("fd00::1".parse().expect("address")));
    assert!(!single.contains("fd00::2".parse().expect("address")));
    let everything: ProxyNetwork = "::/0".parse().expect("network");
    assert!(everything.contains("2001:db8::1".parse().expect("address")));
}
