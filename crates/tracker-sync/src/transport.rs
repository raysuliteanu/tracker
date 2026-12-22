//! The HTTP transport the engine talks to the relay through, as a trait so
//! tests can stand in for the network.

use thiserror::Error;
use tracker_proto::SessionToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

/// One protocol request. `path` includes the query; the transport adds the
/// relay's origin.
#[derive(Debug)]
pub struct Request<'a> {
    pub method: Method,
    pub path: String,
    pub body: Option<Vec<u8>>,
    pub token: Option<&'a SessionToken>,
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    /// Seconds, from `Retry-After`.
    pub retry_after: Option<u64>,
    /// The relay's ID for the request, from `X-Request-Id`, for its log.
    pub request_id: Option<String>,
}

/// Failures before a response arrives. DNS failures, refused connections and
/// timeouts mean the device is offline, which is not a sync failure.
#[derive(Debug, Error)]
pub enum TransportError {
    #[error("the relay cannot be reached: {0}")]
    Offline(String),
    /// TLS or certificate failures, which are failures and not offline.
    #[error("the connection to the relay failed: {0}")]
    Connection(String),
}

/// How requests reach the relay. Tests use the relay in process.
pub trait Transport {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError>;

    /// Called as each sync engine opens. A transport that keeps connections
    /// open between requests closes the idle ones, so that each sync starts
    /// on new connections: one kept from an earlier sync may have died with
    /// a network change, such as a new address, and a request on it would
    /// wait for the whole request timeout while the sync lock is held.
    fn close_idle_connections(&self) {}
}
