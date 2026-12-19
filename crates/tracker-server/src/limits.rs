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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Request,
    Challenge,
}

struct Bucket {
    tokens: f64,
    updated: Instant,
}

/// Token buckets that refill evenly over a minute.
#[derive(Default)]
pub(crate) struct Limiter {
    buckets: Mutex<HashMap<(IpAddr, Kind), Bucket>>,
}

impl Limiter {
    /// Takes one token, or returns how long until one is available.
    fn take(&self, key: (IpAddr, Kind), per_minute: u32, now: Instant) -> Result<(), Duration> {
        let capacity = f64::from(per_minute.max(1));
        let per_second = capacity / 60.0;
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if buckets.len() > 100_000 {
            // Forget addresses whose buckets have refilled.
            buckets.retain(|_, bucket| {
                now.duration_since(bucket.updated).as_secs_f64() * per_second + bucket.tokens
                    < capacity
            });
        }
        let bucket = buckets.entry(key).or_insert(Bucket {
            tokens: capacity,
            updated: now,
        });
        let elapsed = now.duration_since(bucket.updated).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * per_second).min(capacity);
        bucket.updated = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - bucket.tokens) / per_second))
        }
    }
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
        if let Err(wait) = state.limiter.take((address, kind), per_minute, now) {
            // In full, to allow blocking, but without the account.
            tracing::info!(client = %address, limit = ?kind, "rate limited");
            let mut response =
                crate::error_response(StatusCode::TOO_MANY_REQUESTS, ErrorCode::RateLimited, None);
            let seconds = wait.as_secs_f64().ceil().max(1.0) as u64;
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            return response.into_response();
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
