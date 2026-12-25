//! Per-IP request rates. Counters live in each server process, so instances
//! behind a load balancer each allow the full rate; account quotas, which must
//! be exact, live in storage instead.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, Request, State, connect_info::MockConnectInfo},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use tracker_proto::ErrorCode;

use crate::ProxyNetwork;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimits {
    /// Requests of any kind from one address.
    pub requests_per_minute: u32,
    /// Challenges from one address. Challenges expire after a minute, so
    /// this also bounds how many one address has outstanding.
    pub challenges_per_minute: u32,
}

/// Per-account limits on the sharing routes (docs/sync-wire-protocol.md,
/// "Logs and limits"). Rates are kept in each server process, like the
/// per-address rates; the caps are enforced in storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharingLimits {
    /// Key bundle fetches by one account's devices.
    pub key_bundle_fetches_per_hour: u32,
    /// Devices registered from a record, counted for the account they join
    /// and, if another, for the account that registers them.
    pub device_registrations_per_hour: u32,
    /// The devices an account may have before one more is registered from a
    /// record.
    pub max_devices: u32,
    /// Rosters that one account's devices try to create.
    pub roster_creations_per_hour: u32,
    /// The rosters an account may own.
    pub max_rosters: u32,
    /// Invitations that one account's devices post to mailboxes.
    pub mailbox_posts_per_hour: u32,
    /// The invitations an account may have in mailboxes at once, waiting for
    /// their recipients.
    pub max_invitations: u32,
    /// The ciphertext bytes that the stream of one shared project may hold.
    /// They count against the owner's quota too; this limit, below it, keeps
    /// the members of one project from using up the owner's storage for the
    /// others.
    pub max_project_bytes: u64,
    /// The most envelope digests that a cut manifest may hold, so the most
    /// envelopes that one key epoch of a project may hold when a member is
    /// removed. `Info` reports it.
    pub max_cut_digests: u64,
    /// Cut manifests that one account's devices put.
    pub manifest_puts_per_hour: u32,
    /// Key updates that one account's devices post.
    pub key_update_posts_per_hour: u32,
    /// The key updates an account may have waiting for their recipients at
    /// once.
    pub max_key_updates: u32,
    /// Device list entries that one account's devices append, to its own
    /// list or to another account's.
    pub device_list_appends_per_hour: u32,
}

impl Default for SharingLimits {
    fn default() -> Self {
        Self {
            key_bundle_fetches_per_hour: 600,
            device_registrations_per_hour: 100,
            max_devices: 100,
            roster_creations_per_hour: 100,
            max_rosters: 1000,
            mailbox_posts_per_hour: 600,
            max_invitations: 1000,
            max_project_bytes: 256 * 1024 * 1024,
            // 8 MiB of digests.
            max_cut_digests: 256 * 1024,
            manifest_puts_per_hour: 100,
            key_update_posts_per_hour: 600,
            max_key_updates: 1000,
            device_list_appends_per_hour: 100,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Request,
    Challenge,
    KeyBundleFetch,
    DeviceRegistration,
    RosterCreation,
    MailboxPost,
    ManifestPut,
    KeyUpdatePost,
    DeviceListAppend,
}

/// Whose rate a bucket counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Subject {
    Address(IpAddr),
    Account([u8; 32]),
}

struct Bucket {
    tokens: f64,
    updated: Instant,
    capacity: f64,
    per_second: f64,
}

impl Bucket {
    fn refilled(&self, now: Instant) -> f64 {
        (self.tokens + now.duration_since(self.updated).as_secs_f64() * self.per_second)
            .min(self.capacity)
    }
}

/// Token buckets that refill evenly over their period.
#[derive(Default)]
pub(crate) struct Limiter {
    buckets: Mutex<HashMap<(Subject, Kind), Bucket>>,
}

impl Limiter {
    /// Takes one token, or returns how long until one is available.
    fn take(
        &self,
        key: (Subject, Kind),
        per_period: u32,
        period: Duration,
        now: Instant,
    ) -> Result<(), Duration> {
        let capacity = f64::from(per_period.max(1));
        let per_second = capacity / period.as_secs_f64();
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if buckets.len() > 100_000 {
            // Forget subjects whose buckets have refilled.
            buckets.retain(|_, bucket| bucket.refilled(now) < bucket.capacity);
        }
        let bucket = buckets.entry(key).or_insert(Bucket {
            tokens: capacity,
            updated: now,
            capacity,
            per_second,
        });
        bucket.tokens = bucket.refilled(now);
        bucket.updated = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - bucket.tokens) / per_second))
        }
    }

    /// Takes a key bundle fetch for `account`.
    pub(crate) fn key_bundle_fetch(
        &self,
        account: &[u8; 32],
        limits: SharingLimits,
    ) -> Result<(), Duration> {
        self.take(
            (Subject::Account(*account), Kind::KeyBundleFetch),
            limits.key_bundle_fetches_per_hour,
            HOUR,
            Instant::now(),
        )
    }

    /// Takes a roster creation for `account`.
    pub(crate) fn roster_creation(
        &self,
        account: &[u8; 32],
        limits: SharingLimits,
    ) -> Result<(), Duration> {
        self.take(
            (Subject::Account(*account), Kind::RosterCreation),
            limits.roster_creations_per_hour,
            HOUR,
            Instant::now(),
        )
    }

    /// Takes a mailbox post for `account`.
    pub(crate) fn mailbox_post(
        &self,
        account: &[u8; 32],
        limits: SharingLimits,
    ) -> Result<(), Duration> {
        self.take(
            (Subject::Account(*account), Kind::MailboxPost),
            limits.mailbox_posts_per_hour,
            HOUR,
            Instant::now(),
        )
    }

    /// Takes a cut manifest put for `account`.
    pub(crate) fn manifest_put(
        &self,
        account: &[u8; 32],
        limits: SharingLimits,
    ) -> Result<(), Duration> {
        self.take(
            (Subject::Account(*account), Kind::ManifestPut),
            limits.manifest_puts_per_hour,
            HOUR,
            Instant::now(),
        )
    }

    /// Takes a key update post for `account`.
    pub(crate) fn key_update_post(
        &self,
        account: &[u8; 32],
        limits: SharingLimits,
    ) -> Result<(), Duration> {
        self.take(
            (Subject::Account(*account), Kind::KeyUpdatePost),
            limits.key_update_posts_per_hour,
            HOUR,
            Instant::now(),
        )
    }

    /// Takes a device list append for `account`.
    pub(crate) fn device_list_append(
        &self,
        account: &[u8; 32],
        limits: SharingLimits,
    ) -> Result<(), Duration> {
        self.take(
            (Subject::Account(*account), Kind::DeviceListAppend),
            limits.device_list_appends_per_hour,
            HOUR,
            Instant::now(),
        )
    }

    /// Takes a device registration for each account given.
    pub(crate) fn device_registration(
        &self,
        accounts: &[&[u8; 32]],
        limits: SharingLimits,
    ) -> Result<(), Duration> {
        let now = Instant::now();
        accounts.iter().try_for_each(|account| {
            self.take(
                (Subject::Account(**account), Kind::DeviceRegistration),
                limits.device_registrations_per_hour,
                HOUR,
                now,
            )
        })
    }
}

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// The `429 rate_limited` response, with the seconds to wait.
pub(crate) fn rate_limited(wait: Duration) -> Response {
    let mut response =
        crate::error_response(StatusCode::TOO_MANY_REQUESTS, ErrorCode::RateLimited, None);
    let seconds = wait.as_secs_f64().ceil().max(1.0) as u64;
    if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

/// The client's address: the peer, unless the peer is a trusted proxy, in which
/// case the last address it added to `X-Forwarded-For`.
pub(crate) fn client_address(
    peer: IpAddr,
    headers: &HeaderMap,
    trusted_proxies: &[ProxyNetwork],
) -> IpAddr {
    if !trusted_proxies.iter().any(|network| network.contains(peer)) {
        if headers.contains_key("x-forwarded-for") {
            warn_untrusted_proxy(peer);
        }
        return peer;
    }
    headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|address| address.trim().parse().ok())
        .next_back()
        .unwrap_or(peer)
}

pub(crate) async fn limit<S: Clone + Send + Sync + 'static>(
    State(state): State<crate::api::AppState<S>>,
    request: Request,
    next: Next,
) -> Response {
    // Tests supply the address with `MockConnectInfo`. Without either there
    // is no address to limit.
    let extensions = request.extensions();
    let peer = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0)
        .or_else(|| {
            extensions
                .get::<MockConnectInfo<SocketAddr>>()
                .map(|info| info.0)
        });
    let Some(peer) = peer else {
        return next.run(request).await;
    };
    let config = &state.config;
    let address = client_address(peer.ip(), request.headers(), &config.trusted_proxies);
    let now = Instant::now();
    let mut checks = vec![(Kind::Request, config.rate_limits.requests_per_minute)];
    if request.uri().path() == "/v1/challenges" {
        checks.push((Kind::Challenge, config.rate_limits.challenges_per_minute));
    }
    for (kind, per_minute) in checks {
        if let Err(wait) =
            state
                .limiter
                .take((Subject::Address(address), kind), per_minute, MINUTE, now)
        {
            // In full, to allow blocking, but without the account.
            tracing::info!(client = %address, limit = ?kind, "rate limited");
            return rate_limited(wait).into_response();
        }
    }
    next.run(request).await
}

/// Warns once that a peer sends `X-Forwarded-For` without being a trusted
/// proxy: behind a proxy, every client then shares the proxy's rate limit.
fn warn_untrusted_proxy(peer: IpAddr) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            %peer,
            "X-Forwarded-For from a peer that is not a trusted proxy is ignored; \
             if a proxy is in front of the relay, add it to TRACKER_SERVER_TRUSTED_PROXIES"
        );
    }
}
