//! Server settings, from environment variables so they suit containers and
//! hosting platforms. See `docs/self-hosting.md`.

use std::{net::IpAddr, path::PathBuf, str::FromStr};

use crate::Config;

/// What `tracker-server help` prints. Settings come from the environment, so
/// they are listed here rather than as flags.
pub const USAGE: &str = "\
The Tracker sync relay. It stores and forwards encrypted changes; it never has keys.

Usage: tracker-server [serve | add-invite | help]

Commands:
  serve       Serve the relay (the default)
  add-invite  Create an invite code and print it once
  help        Print this help (also -h, --help)

Settings, from environment variables:
  TRACKER_SERVER_ORIGIN           The public origin clients use, such as
                                  https://relay.example.org (required)
  TRACKER_SERVER_ADDRESS          Listening address [default: 127.0.0.1:8080]
  TRACKER_SERVER_DATABASE         A SQLite path or a postgresql:// URL
                                  [default: tracker-server.sqlite3]
  TRACKER_SERVER_INVITE_REQUIRED  1 to require an invite code to create an
                                  account [default: 0]
  TRACKER_SERVER_MAX_OP_BYTES     The largest encrypted change accepted, from
                                  65536 to 1048576 [default: 65536]
  TRACKER_SERVER_MAX_PROJECT_BYTES
                                  The most encrypted bytes one shared project
                                  may hold, from 1048576 to below the 1 GiB
                                  account quota [default: 268435456]
  TRACKER_SERVER_MAX_CUT_DIGESTS  The most changes one key epoch of a shared
                                  project may hold for a member to be removed,
                                  from 1024 to 4194304 [default: 262144]
  TRACKER_SERVER_TRUSTED_PROXIES  Comma-separated proxy addresses or networks
                                  whose X-Forwarded-For names the client
  TRACKER_SERVER_LOG              Log filter, such as info or debug
                                  [default: info]
  TRACKER_SERVER_LOG_FORMAT       text or json [default: text]
  TRACKER_SERVER_LOG_DETAIL       short or full: full keeps whole account and
                                  device IDs and client addresses, for an
                                  investigation [default: short]

Logs go to stderr, for the platform to collect: docker logs, journalctl.

See docs/self-hosting.md.
";

/// Whether the first argument asks for help.
pub fn wants_help(first: Option<&str>) -> bool {
    matches!(first, Some("help" | "-h" | "--help"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Serve the relay.
    Serve,
    /// Create an invite code, store its digest, and print it once.
    AddInvite,
}

#[derive(Debug, Clone)]
pub enum Database {
    Sqlite(PathBuf),
    Postgres(Box<tokio_postgres::Config>),
}

impl PartialEq for Database {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Sqlite(left), Self::Sqlite(right)) => left == right,
            (Self::Postgres(left), Self::Postgres(right)) => {
                format!("{left:?}") == format!("{right:?}")
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub command: Command,
    pub address: String,
    pub database: Database,
    pub config: Config,
    pub log: crate::LogSettings,
}

impl Settings {
    /// Reads settings with `var`, such as `std::env::var(name).ok()`, and the
    /// command-line arguments after the program name.
    pub fn from_env(
        var: impl Fn(&str) -> Option<String>,
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, String> {
        let command = match args.next().as_deref() {
            None | Some("serve") => Command::Serve,
            Some("add-invite") => Command::AddInvite,
            Some(other) => {
                return Err(format!(
                    "unknown command {other:?}; run tracker-server help"
                ));
            }
        };
        let origin = var("TRACKER_SERVER_ORIGIN")
            .ok_or("set TRACKER_SERVER_ORIGIN to the relay's public HTTPS origin")?
            .parse()
            .map_err(|error| format!("TRACKER_SERVER_ORIGIN: {error}"))?;
        let mut config = Config::new(origin);
        // The binary serves every sharing route and enforces removal.
        config.sharing = true;
        config.removal = true;
        // Not `device_list` yet: until the relay stores device manifests and
        // checks pushes against them (TRK-308), it refuses every removal.
        config.invite_required = match var("TRACKER_SERVER_INVITE_REQUIRED").as_deref() {
            None | Some("0") => false,
            Some("1") => true,
            Some(_) => return Err("TRACKER_SERVER_INVITE_REQUIRED must be 0 or 1".to_owned()),
        };
        if let Some(proxies) = var("TRACKER_SERVER_TRUSTED_PROXIES") {
            config.trusted_proxies = proxies
                .split(',')
                .map(str::trim)
                .filter(|proxy| !proxy.is_empty())
                .map(str::parse)
                .collect::<Result<_, _>>()
                .map_err(|error| format!("TRACKER_SERVER_TRUSTED_PROXIES: {error}"))?;
        }
        if let Some(value) = var("TRACKER_SERVER_MAX_OP_BYTES") {
            // At least the default, which every op that clients accept fits
            // (TRK-123); at most one batch, or the op could never be sent.
            let range = config.max_ciphertext_bytes..=config.max_batch_bytes;
            config.max_ciphertext_bytes = value
                .parse()
                .ok()
                .filter(|bytes| range.contains(bytes))
                .ok_or_else(|| {
                    format!(
                        "TRACKER_SERVER_MAX_OP_BYTES must be a number of bytes from {} to {}",
                        range.start(),
                        range.end()
                    )
                })?;
        }
        if let Some(value) = var("TRACKER_SERVER_MAX_PROJECT_BYTES") {
            // At least one batch, so that any push can be stored; below the
            // account quota, so that members cannot use up the owner's
            // storage for other projects.
            let range = config.max_batch_bytes..config.quota.max_bytes;
            config.sharing_limits.max_project_bytes = value
                .parse()
                .ok()
                .filter(|bytes| range.contains(bytes))
                .ok_or_else(|| {
                    format!(
                        "TRACKER_SERVER_MAX_PROJECT_BYTES must be a number of bytes from {} to {}",
                        range.start,
                        range.end - 1
                    )
                })?;
        }
        if let Some(value) = var("TRACKER_SERVER_MAX_CUT_DIGESTS") {
            // A manifest of the largest size stays a body the relay can take
            // in one request: 128 MiB of digests at most.
            let range = 1024..=4 * 1024 * 1024;
            config.sharing_limits.max_cut_digests = value
                .parse()
                .ok()
                .filter(|digests| range.contains(digests))
                .ok_or_else(|| {
                    format!(
                        "TRACKER_SERVER_MAX_CUT_DIGESTS must be a number from {} to {}",
                        range.start(),
                        range.end()
                    )
                })?;
        }
        let mut log = crate::LogSettings::default();
        if let Some(filter) = var("TRACKER_SERVER_LOG") {
            tracing_subscriber::EnvFilter::try_new(&filter)
                .map_err(|error| format!("TRACKER_SERVER_LOG: {error}"))?;
            log.filter = filter;
        }
        log.format = match var("TRACKER_SERVER_LOG_FORMAT").as_deref() {
            None | Some("text") => crate::LogFormat::Text,
            Some("json") => crate::LogFormat::Json,
            Some(_) => return Err("TRACKER_SERVER_LOG_FORMAT must be text or json".to_owned()),
        };
        log.detail = match var("TRACKER_SERVER_LOG_DETAIL").as_deref() {
            None | Some("short") => crate::LogDetail::Short,
            Some("full") => crate::LogDetail::Full,
            Some(_) => return Err("TRACKER_SERVER_LOG_DETAIL must be short or full".to_owned()),
        };
        config.log_detail = log.detail;
        let database = match var("TRACKER_SERVER_DATABASE") {
            Some(url) if url.starts_with("postgres://") || url.starts_with("postgresql://") => {
                Database::Postgres(Box::new(url.parse().map_err(|_| {
                    "TRACKER_SERVER_DATABASE is not a valid Postgres URL".to_owned()
                })?))
            }
            Some(path) => Database::Sqlite(path.into()),
            None => Database::Sqlite("tracker-server.sqlite3".into()),
        };
        Ok(Self {
            command,
            address: var("TRACKER_SERVER_ADDRESS").unwrap_or_else(|| "127.0.0.1:8080".to_owned()),
            database,
            config,
            log,
        })
    }
}

/// An address or a network, such as `10.0.0.0/8`, of trusted proxies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyNetwork {
    network: IpAddr,
    prefix: u8,
}

impl ProxyNetwork {
    pub fn contains(&self, address: IpAddr) -> bool {
        match (self.network, address) {
            (IpAddr::V4(network), IpAddr::V4(address)) => same_prefix(
                network.to_bits().into(),
                address.to_bits().into(),
                self.prefix,
                32,
            ),
            (IpAddr::V6(network), IpAddr::V6(address)) => {
                same_prefix(network.to_bits(), address.to_bits(), self.prefix, 128)
            }
            _ => false,
        }
    }
}

fn same_prefix(network: u128, address: u128, prefix: u8, width: u8) -> bool {
    let ignored = u32::from(width - prefix);
    network.checked_shr(ignored).unwrap_or(0) == address.checked_shr(ignored).unwrap_or(0)
}

impl FromStr for ProxyNetwork {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || format!("{text:?} is not an address or network");
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text, None),
        };
        let network: IpAddr = address.parse().map_err(|_| invalid())?;
        let width = if network.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(prefix) => prefix.parse().map_err(|_| invalid())?,
            None => width,
        };
        if prefix > width {
            return Err(invalid());
        }
        Ok(Self { network, prefix })
    }
}
