//! Trusted-proxy-aware client-IP resolution (port of Go's `ClientIP` + `ParseCIDRs`).
//!
//! The direct peer (the kernel-observed connection address) is the ground truth.
//! `X-Forwarded-For` is honored ONLY when that peer is itself a trusted proxy; then the
//! chain is walked RIGHT-TO-LEFT and the first hop NOT in the trusted set is returned
//! (or the peer, when that hop does not parse) — never index 0. A reverse proxy
//! APPENDS the real peer on the right, so `XFF[0]` is fully attacker-controlled:
//! trusting it would let a fresh fake per request mint a fresh bucket and bypass the
//! limit. This is the exact spoof the framework XFF
//! extractors (which trust the header unconditionally) do NOT guard.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::http::HeaderMap;
use ipnet::{IpNet, Ipv4Net, Ipv6Net};

/// Parses a comma-separated trusted-proxy list (`TRUSTED_PROXY_CIDRS`). Blank entries
/// are skipped; an empty/whitespace input yields an empty vec. Accepts both CIDR forms
/// (`10.0.0.0/8`) and — a deliberate, safe superset of Go's `net.ParseCIDR`-only parser
/// — bare host IPs (`10.0.0.1`, treated as a `/32` or `/128`). A genuinely malformed
/// entry is an error, exactly as Go's `ParseCIDRs` propagates one.
pub fn parse_cidrs(csv: &str) -> Result<Vec<IpNet>, String> {
    let mut out = Vec::new();
    for part in csv.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        out.push(parse_one(part)?);
    }
    Ok(out)
}

/// Parses one trusted-proxy entry: a CIDR, or a bare IP promoted to a host network.
fn parse_one(part: &str) -> Result<IpNet, String> {
    if let Ok(net) = part.parse::<IpNet>() {
        return Ok(net);
    }
    match part.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => Ok(IpNet::V4(Ipv4Net::new(v4, 32).expect("32 is a valid v4 prefix"))),
        Ok(IpAddr::V6(v6)) => {
            Ok(IpNet::V6(Ipv6Net::new(v6, 128).expect("128 is a valid v6 prefix")))
        }
        Err(_) => Err(format!("invalid trusted proxy CIDR or IP: {part:?}")),
    }
}

/// Whether `ip` falls within any trusted CIDR.
fn is_trusted(ip: IpAddr, trusted: &[IpNet]) -> bool {
    trusted.iter().any(|net| net.contains(&ip))
}

/// Resolves the trustworthy client IP for `remote` (the direct peer), consulting
/// `X-Forwarded-For` ONLY when `remote` is itself a trusted proxy. Every
/// `X-Forwarded-For` line of `headers` is read, in arrival order, as one comma list: a
/// proxy may append its hop as a separate line, so the first line alone is the client's.
/// `X-Real-IP` is never read; the client controls it.
///
/// - `remote` not trusted → return `remote`; the forwarding header is spoofable and
///   ignored.
/// - `remote` trusted → walk the chain right-to-left past the hops that parse and are
///   trusted; the first other hop is the client. A hop the client wrote sits left of
///   every hop a trusted proxy appended, so the walk stops there: when that hop does not
///   parse (garbage, `unknown`, an empty hop, a line that is not visible ASCII), the
///   client is `remote`, never a hop further left the client also wrote.
/// - only trusted hops, or no `X-Forwarded-For` → `remote`.
///
/// Addresses come back canonical (a v4-mapped v6 address is v4), and a hop may carry a
/// port or brackets (`ip:port`, `[v6]`, `[v6]:port`).
pub fn client_ip(remote: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let remote = remote.to_canonical();
    if !is_trusted(remote, trusted) {
        return remote;
    }
    for line in headers.get_all("x-forwarded-for").iter().rev() {
        let Ok(line) = line.to_str() else {
            return remote;
        };
        for hop in line.rsplit(',') {
            match hop_ip(hop.trim()) {
                Some(ip) if is_trusted(ip, trusted) => continue,
                Some(ip) => return ip,
                None => return remote,
            }
        }
    }
    remote
}

/// One forwarded address as a canonical [`IpAddr`]: `ip`, `ip:port`, `[v6]` or `[v6]:port`.
fn hop_ip(hop: &str) -> Option<IpAddr> {
    let ip = hop
        .parse::<IpAddr>()
        .ok()
        .or_else(|| hop.parse::<SocketAddr>().ok().map(|addr| addr.ip()))
        .or_else(|| {
            let inner = hop.strip_prefix('[')?.strip_suffix(']')?;
            inner.parse::<Ipv6Addr>().ok().map(IpAddr::V6)
        })?;
    Some(ip.to_canonical())
}

#[cfg(test)]
#[path = "client_ip_tests.rs"]
mod client_ip_tests;

#[cfg(test)]
#[path = "client_ip_prop_tests.rs"]
mod client_ip_prop_tests;
