//! The HTTPS transport to a relay (M2-D.13): blocking, trusting the operating
//! system's certificate authorities through rustls with the ring provider.

use std::{
    io::Read as _,
    net::IpAddr,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use ureq::{
    Agent,
    config::Config,
    tls::{RootCerts, TlsConfig, TlsProvider},
};

use crate::{Method, Request, Response, Transport, TransportError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A whole request, including a page of up to the relay's byte limit.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Larger than any page the relay sends (1 MiB of envelopes plus framing).
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

pub struct HttpTransport {
    config: Config,
    /// Replaced, with its idle connections, by `close_idle_connections`.
    agent: Mutex<Agent>,
    base: String,
}

impl HttpTransport {
    /// `base` is `https://host[:port]`, or `http://` to a loopback address,
    /// as for a local relay or one behind a proxy on the same machine. The
    /// relay origin used in proofs is separate and always HTTPS.
    pub fn new(base: &str) -> Result<Self, TransportError> {
        Self::with_timeout(base, REQUEST_TIMEOUT)
    }

    /// As `new`, with each request, connecting included, limited to
    /// `timeout`: for checks that must not wait long, as `tracker doctor`'s.
    pub fn with_timeout(base: &str, timeout: Duration) -> Result<Self, TransportError> {
        check_base(base)?;
        // ring has no post-quantum key exchange, which is why rustls deprecates
        // its default provider. TLS here carries only end-to-end-encrypted
        // envelopes and short-lived session tokens.
        #[expect(deprecated, reason = "ring is the chosen provider; see above")]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(provider)
            .build();
        let config = Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(CONNECT_TIMEOUT.min(timeout)))
            .timeout_global(Some(timeout))
            .user_agent(concat!("tracker/", env!("CARGO_PKG_VERSION")))
            .build();
        Ok(Self {
            agent: Mutex::new(Agent::new_with_config(config.clone())),
            config,
            base: base.to_owned(),
        })
    }
}

impl Transport for HttpTransport {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        // A clone shares the pool; the lock is not held during the request.
        let agent = self
            .agent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let url = format!("{}{}", self.base, request.path);
        let token = request
            .token
            .map(|token| format!("Bearer {}", token.to_base64url()));
        let result = match request.method {
            Method::Get => {
                let mut call = agent.get(&url);
                if let Some(token) = &token {
                    call = call.header("Authorization", token);
                }
                call.call()
            }
            Method::Delete => {
                let mut call = agent.delete(&url);
                if let Some(token) = &token {
                    call = call.header("Authorization", token);
                }
                call.call()
            }
            Method::Post | Method::Put => {
                let call = if request.method == Method::Put {
                    agent.put(&url)
                } else {
                    agent.post(&url)
                };
                let mut call = call.header("Content-Type", "application/json");
                if let Some(token) = &token {
                    call = call.header("Authorization", token);
                }
                call.send(request.body.unwrap_or_default())
            }
        };
        let mut response = result.map_err(classify)?;
        let retry_after = response
            .headers()
            .get("Retry-After")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse().ok());
        let request_id = response
            .headers()
            .get("X-Request-Id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let status = response.status().as_u16();
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(MAX_RESPONSE_BYTES)
            .read_to_end(&mut body)
            .map_err(|error| {
                TransportError::Offline(format!("the response was cut off: {error}"))
            })?;
        Ok(Response {
            status,
            body,
            retry_after,
            request_id,
        })
    }

    /// A new agent has an empty pool; the old one's connections close when
    /// it drops. ureq resolves the host before it looks in the pool, so a
    /// pooled connection survives an offline spell and is reused after it.
    fn close_idle_connections(&self) {
        *self.agent.lock().unwrap_or_else(PoisonError::into_inner) =
            Agent::new_with_config(self.config.clone());
    }
}

/// DNS failures, refused connections and timeouts are offline; TLS and
/// certificate errors, and anything else, are failures.
fn classify(error: ureq::Error) -> TransportError {
    match error {
        // TLS errors, such as an untrusted certificate, arrive wrapped in I/O.
        ureq::Error::Io(io)
            if io
                .get_ref()
                .is_some_and(|inner| inner.downcast_ref::<rustls::Error>().is_some()) =>
        {
            TransportError::Connection(io.to_string())
        }
        ureq::Error::Io(_)
        | ureq::Error::Timeout(_)
        | ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::BodyStalled => TransportError::Offline(error.to_string()),
        other => TransportError::Connection(other.to_string()),
    }
}

fn check_base(base: &str) -> Result<(), TransportError> {
    let invalid = || {
        TransportError::Connection(format!(
            "relay address must be https://host[:port], or http:// to a loopback address: {base}"
        ))
    };
    let (scheme, authority) = base.split_once("://").ok_or_else(invalid)?;
    if authority.is_empty() || authority.contains(['/', '?', '#', '@']) {
        return Err(invalid());
    }
    match scheme {
        "https" => Ok(()),
        "http" if is_loopback(authority) => Ok(()),
        _ => Err(invalid()),
    }
}

fn is_loopback(authority: &str) -> bool {
    let host = match authority.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map_or(rest, |(host, _)| host),
        None => authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host),
    };
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
