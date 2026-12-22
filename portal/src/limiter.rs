//! The per-client limit on starting a sign-in (`POST /login`, owner decision Q2): a token bucket per
//! client, as the admin's login limiter (5 a second, a burst of 20), keyed by [`bucket_key`]: an IPv4
//! address, or an IPv6 /64. The client IP is the TCP
//! peer, or the `X-Forwarded-For` hop a configured trusted proxy names ([`client_ip`]). The bucket
//! map is capped: a full bucket admits exactly what a new one would, so at the cap the full buckets
//! are dropped (at most once a [`SWEEP_EVERY`]), and a new IP that still finds the map full is refused.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use ipnet::IpNet;

use crate::transfers::Limits;

/// Sign-ins a client IP may start per second once its burst is spent.
pub(crate) const LOGIN_RATE: f64 = 5.0;
/// Sign-ins a client IP may start at once.
pub(crate) const LOGIN_BURST: u32 = 20;
/// The most client IPs the limiter tracks at once.
pub(crate) const MAX_CLIENTS: usize = 65_536;
/// The least time between two sweeps of the full map.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

struct Bucket {
    tokens: f64,
    last: Instant,
}

struct Buckets {
    by_ip: HashMap<IpAddr, Bucket>,
    last_sweep: Option<Instant>,
}

/// A token bucket per client IP: `rate` tokens a second up to `burst`, one spent per admitted call.
pub(crate) struct Limiter {
    rate: f64,
    burst: f64,
    max_clients: usize,
    buckets: Mutex<Buckets>,
}

impl Limiter {
    pub(crate) fn new(rate: f64, burst: u32, max_clients: usize) -> Self {
        let buckets = Buckets {
            by_ip: HashMap::new(),
            last_sweep: None,
        };
        Limiter {
            rate,
            burst: f64::from(burst),
            max_clients,
            buckets: Mutex::new(buckets),
        }
    }

    /// The sign-in limiter: [`LOGIN_RATE`], [`LOGIN_BURST`], [`MAX_CLIENTS`].
    pub(crate) fn login() -> Self {
        Self::new(LOGIN_RATE, LOGIN_BURST, MAX_CLIENTS)
    }

    /// The limit of a visitor's media requests: as many at once as may run and wait for one reader, then as sign-ins.
    pub(crate) fn media() -> Self {
        let burst = Limits::IMAGES.reader + Limits::IMAGES.reader_waiting;
        Self::new(LOGIN_RATE, burst as u32, MAX_CLIENTS)
    }

    /// Whether `ip` may go on at `now`, spending one of its tokens; a new IP starts with a full
    /// bucket. `now` must not go backwards for one IP (an earlier `now` refills nothing).
    pub(crate) fn allow(&self, ip: IpAddr, now: Instant) -> bool {
        let ip = bucket_key(ip);
        let (rate, burst) = (self.rate, self.burst);
        let refilled = |bucket: &Bucket| {
            (bucket.tokens + now.saturating_duration_since(bucket.last).as_secs_f64() * rate).min(burst)
        };
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if !buckets.by_ip.contains_key(&ip) && buckets.by_ip.len() >= self.max_clients {
            if buckets
                .last_sweep
                .is_none_or(|last| now.saturating_duration_since(last) >= SWEEP_EVERY)
            {
                buckets.last_sweep = Some(now);
                buckets.by_ip.retain(|_, bucket| refilled(bucket) < burst);
            }
            if buckets.by_ip.len() >= self.max_clients {
                return false;
            }
        }
        let bucket = buckets.by_ip.entry(ip).or_insert(Bucket {
            tokens: burst,
            last: now,
        });
        bucket.tokens = refilled(bucket);
        bucket.last = bucket.last.max(now);
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// How many client IPs hold a bucket.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.buckets.lock().unwrap().by_ip.len()
    }
}

/// The bucket a client address draws from: an IPv4 address (a v4-mapped v6 address is its v4
/// address) as itself, an IPv6 address as its /64, since one client holds a whole /64 and would
/// otherwise mint a fresh bucket per address.
pub(crate) fn bucket_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        v4 => v4,
    }
}

/// The client behind a request from `peer`: `peer` itself unless it is in `trusted`; then the
/// hops of every `X-Forwarded-For` line of `headers`, in order, are walked from the right past
/// trusted proxies, and the first other hop is the client, with any port or brackets dropped. A
/// hop the client wrote sits left of every hop a trusted proxy appended, so the walk stops at the
/// first untrusted hop: when that hop does not parse, or its line is not visible ASCII, the client
/// is `peer`, never a hop further left. Only trusted hops, or none: `peer`.
pub(crate) fn client_ip(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let peer = peer.to_canonical();
    let is_trusted = |ip: &IpAddr| trusted.iter().any(|net| net.contains(ip));
    if !is_trusted(&peer) {
        return peer;
    }
    for line in headers.get_all("x-forwarded-for").iter().rev() {
        let Ok(line) = line.to_str() else {
            return peer;
        };
        for hop in line.rsplit(',') {
            match hop_ip(hop.trim()) {
                Some(ip) if is_trusted(&ip) => continue,
                Some(ip) => return ip,
                None => return peer,
            }
        }
    }
    peer
}

/// One `X-Forwarded-For` hop as an address: `ip`, `ip:port`, `[v6]` or `[v6]:port`.
fn hop_ip(hop: &str) -> Option<IpAddr> {
    let ip = hop
        .parse::<IpAddr>()
        .ok()
        .or_else(|| hop.parse::<SocketAddr>().ok().map(|addr| addr.ip()))
        .or_else(|| {
            hop.strip_prefix('[')?
                .strip_suffix(']')?
                .parse::<Ipv6Addr>()
                .ok()
                .map(IpAddr::V6)
        })?;
    Some(ip.to_canonical())
}

#[cfg(test)]
#[path = "limiter_tests.rs"]
mod tests;
