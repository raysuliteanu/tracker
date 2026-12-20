//! A relay's canonical HTTPS origin, which both sides sign over and so must
//! spell identically.

use std::{net::Ipv6Addr, str::FromStr};

use thiserror::Error;

/// The canonical ASCII HTTPS origin of a relay. Both sides take it from their
/// own configuration, never from a message.
///
/// Parsing only accepts text that is already canonical; it never rewrites it.
/// The client and the relay share this check, so they always sign and verify
/// the same bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "relay origin must look like https://host or https://host:port, in lowercase ASCII, \
     without the default port, a path or a trailing slash"
)]
pub struct InvalidOrigin;

impl Origin {
    const MAX_LENGTH: usize = 512;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Origin {
    type Err = InvalidOrigin;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() > Self::MAX_LENGTH {
            return Err(InvalidOrigin);
        }
        let authority = text.strip_prefix("https://").ok_or(InvalidOrigin)?;
        let (host_is_valid, port) = match authority.strip_prefix('[') {
            Some(bracketed) => {
                let (address, rest) = bracketed.split_once(']').ok_or(InvalidOrigin)?;
                (is_ipv6(address), port_after(rest)?)
            }
            None => match authority.split_once(':') {
                Some((host, port)) => (is_host(host), Some(port)),
                None => (is_host(authority), None),
            },
        };
        if !host_is_valid || !port.is_none_or(is_port) {
            return Err(InvalidOrigin);
        }
        Ok(Self(text.to_owned()))
    }
}

fn port_after(rest: &str) -> Result<Option<&str>, InvalidOrigin> {
    if rest.is_empty() {
        return Ok(None);
    }
    rest.strip_prefix(':').map(Some).ok_or(InvalidOrigin)
}

/// A port other than 443, the default, in decimal with no leading zero.
fn is_port(port: &str) -> bool {
    port.bytes().all(|byte| byte.is_ascii_digit())
        && !port.starts_with('0')
        && port
            .parse::<u16>()
            .is_ok_and(|port| port != 0 && port != 443)
}

/// A lowercase DNS name in ASCII (IDNA names in their `xn--` form), or an IPv4
/// address in dotted decimal.
fn is_host(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let last = labels.last().copied().unwrap_or_default();
    // URL parsers read a host whose last label is numeric as an IPv4 address.
    if last.starts_with(|first: char| first.is_ascii_digit()) {
        return labels.len() == 4 && labels.iter().all(|label| is_ipv4_part(label));
    }
    host.len() <= 253 && labels.iter().all(|label| is_dns_label(label))
}

fn is_dns_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn is_ipv4_part(part: &str) -> bool {
    !part.is_empty()
        && part.bytes().all(|byte| byte.is_ascii_digit())
        && (part == "0" || !part.starts_with('0'))
        && part.parse::<u8>().is_ok()
}

/// An IPv6 address in its RFC 5952 form. Addresses with an embedded IPv4 part
/// are refused, because URL parsers and Rust write them differently.
fn is_ipv6(address: &str) -> bool {
    !address.contains('.')
        && address
            .parse::<Ipv6Addr>()
            .is_ok_and(|parsed| parsed.to_string() == address)
}
