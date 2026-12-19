//! The relay's logs (TRK-138; docs/relay-issues.md). They go to stderr only,
//! for the platform to collect and rotate: docker logs, journald, launchd.
//! Each request gets an ID, returned as `X-Request-Id`, and one line when it
//! ends. Secrets never appear; account and device IDs are shortened and client
//! addresses truncated unless `TRACKER_SERVER_LOG_DETAIL=full`.

use std::{
    io::IsTerminal as _,
    net::{IpAddr, SocketAddr},
    time::Instant,
};

use axum::{
    extract::{ConnectInfo, MatchedPath, Request, State, connect_info::MockConnectInfo},
    http::{HeaderValue, header},
    middleware::Next,
    response::Response,
};
use tracing::{Instrument as _, field::Empty};
use tracker_proto::ErrorCode;

/// How log lines are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogFormat {
    #[default]
    Text,
    /// One JSON object per line, for log collectors.
    Json,
}

/// How much of personal metadata the logs keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogDetail {
    /// IDs shortened to 8 hexadecimal characters; addresses truncated to
    /// their network (/24 or /48), except in rate-limit events.
    #[default]
    Short,
    /// Full IDs and addresses, for an investigation.
    Full,
}

/// The `TRACKER_SERVER_LOG*` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSettings {
    /// A `tracing` filter, such as `info` or `tracker_server=debug`.
    pub filter: String,
    pub format: LogFormat,
    pub detail: LogDetail,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            filter: "info".to_owned(),
            format: LogFormat::default(),
            detail: LogDetail::default(),
        }
    }
}

/// Starts writing logs to stderr. Call once, before serving.
pub fn init(settings: &LogSettings) -> Result<(), String> {
    let filter = tracing_subscriber::EnvFilter::try_new(&settings.filter)
        .map_err(|error| format!("TRACKER_SERVER_LOG: {error}"))?;
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal());
    let result = match settings.format {
        LogFormat::Text => builder.try_init(),
        LogFormat::Json => builder.json().with_current_span(true).try_init(),
    };
    result.map_err(|error| error.to_string())
}

/// An account, device or stream ID as the logs show it.
pub(crate) fn id(bytes: &[u8], detail: LogDetail) -> String {
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    match detail {
        LogDetail::Short => hex.chars().take(8).collect(),
        LogDetail::Full => hex,
    }
}

/// A client address as request lines show it.
pub(crate) fn address(address: IpAddr, detail: LogDetail) -> String {
    match (detail, address) {
        (LogDetail::Full, _) => address.to_string(),
        (LogDetail::Short, IpAddr::V4(v4)) => {
            let [a, b, c, _] = v4.octets();
            format!("{a}.{b}.{c}.0/24")
        }
        (LogDetail::Short, IpAddr::V6(v6)) => {
            let segments = v6.segments();
            format!("{:x}:{:x}:{:x}::/48", segments[0], segments[1], segments[2])
        }
    }
}

/// Records the account and device a request acts for on its log line.
pub(crate) fn record_identity(account: &[u8], device: &[u8], detail: LogDetail) {
    let span = tracing::Span::current();
    span.record("account", id(account, detail));
    span.record("device", id(device, detail));
}

/// Records why a request failed, for the operator; the client sees only the
/// error code.
pub(crate) fn record_reason(reason: &'static str) {
    tracing::Span::current().record("reason", reason);
}

/// The request's peer, from the connection or, in tests, `MockConnectInfo`.
pub(crate) fn peer(request: &Request) -> Option<SocketAddr> {
    let extensions = request.extensions();
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0)
        .or_else(|| {
            extensions
                .get::<MockConnectInfo<SocketAddr>>()
                .map(|info| info.0)
        })
}

/// Gives each request an ID and a span, and logs one line when it ends.
pub(crate) async fn log_requests<S: Clone + Send + Sync + 'static>(
    State(state): State<crate::api::AppState<S>>,
    request: Request,
    next: Next,
) -> Response {
    let mut id_bytes = [0u8; 8];
    // Without randomness the request still runs; its ID is then all zeros.
    let _ = getrandom::fill(&mut id_bytes);
    let request_id = id(&id_bytes, LogDetail::Full);
    let detail = state.config.log_detail;
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_owned(), |path| path.as_str().to_owned());
    let client = peer(&request).map(|peer| {
        let client = crate::limits::client_address(
            peer.ip(),
            request.headers(),
            &state.config.trusted_proxies,
        );
        address(client, detail)
    });
    let bytes_in = content_length(request.headers());
    let span = tracing::info_span!(
        "request",
        id = %request_id,
        account = Empty,
        device = Empty,
        reason = Empty,
    );
    let started = Instant::now();
    let mut response = next.run(request).instrument(span.clone()).await;
    let milliseconds = started.elapsed().as_millis();
    let status = response.status().as_u16();
    let code = response
        .extensions()
        .get::<ErrorCode>()
        .and_then(|code| serde_json::to_value(code).ok())
        .and_then(|value| value.as_str().map(str::to_owned));
    // Bodies built in memory know their size before the server writes it.
    let bytes_out = axum::body::HttpBody::size_hint(response.body())
        .exact()
        .unwrap_or_else(|| content_length(response.headers()));
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-request-id", value);
    }
    span.in_scope(|| {
        let code = code.as_deref().unwrap_or("-");
        let client = client.as_deref().unwrap_or("-");
        if status >= 500 {
            tracing::error!(%method, route, status, code, milliseconds, bytes_in, bytes_out, client, "request");
        } else {
            tracing::info!(%method, route, status, code, milliseconds, bytes_in, bytes_out, client, "request");
        }
    });
    response
}

fn content_length(headers: &axum::http::HeaderMap) -> u64 {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_addresses_are_shortened_unless_full() {
        let bytes = [0xab; 32];
        assert_eq!(id(&bytes, LogDetail::Short), "abababab");
        assert_eq!(id(&bytes, LogDetail::Full).len(), 64);
        let v4: IpAddr = "203.0.113.42".parse().expect("v4");
        assert_eq!(address(v4, LogDetail::Short), "203.0.113.0/24");
        assert_eq!(address(v4, LogDetail::Full), "203.0.113.42");
        let v6: IpAddr = "2001:db8:abcd:12::1".parse().expect("v6");
        assert_eq!(address(v6, LogDetail::Short), "2001:db8:abcd::/48");
    }
}
