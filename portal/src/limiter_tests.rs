//! The sign-in limiter's bucket arithmetic and cap on a fixed clock, and the client IP rule.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use ipnet::IpNet;

use super::{client_ip, Limiter, LOGIN_BURST};

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn a_client_gets_its_burst_then_five_a_second() {
    let limiter = Limiter::login();
    let now = Instant::now();
    let client = ip("198.51.100.7");
    for n in 0..LOGIN_BURST {
        assert!(limiter.allow(client, now), "call {n} of the burst");
    }
    assert!(!limiter.allow(client, now), "the burst is spent");
    assert!(limiter.allow(ip("198.51.100.8"), now), "another client has its own bucket");
    let later = now + Duration::from_millis(200);
    assert!(limiter.allow(client, later), "a fifth of a second refills one token");
    assert!(!limiter.allow(client, later));
}

#[test]
fn at_the_cap_full_buckets_go_and_a_new_client_is_refused_while_none_is_full() {
    // Ten tokens a second: a spent bucket is full again a tenth of a second later.
    let limiter = Limiter::new(10.0, 2, 2);
    let now = Instant::now();
    assert!(limiter.allow(ip("192.0.2.1"), now));
    assert!(limiter.allow(ip("192.0.2.2"), now));
    assert!(!limiter.allow(ip("192.0.2.3"), now), "the map is full and no bucket is full");
    assert_eq!(limiter.len(), 2);
    let full_again = now + Duration::from_millis(500);
    assert!(!limiter.allow(ip("192.0.2.3"), full_again), "one sweep a second at most");
    assert_eq!(limiter.len(), 2);
    let next_sweep = now + Duration::from_secs(1);
    assert!(limiter.allow(ip("192.0.2.3"), next_sweep), "the full buckets were swept");
    assert_eq!(limiter.len(), 1);
}

#[test]
fn forwarded_hops_count_only_behind_a_trusted_proxy() {
    let trusted: Vec<IpNet> = vec!["10.0.0.0/8".parse().unwrap()];
    let proxy = ip("10.0.0.5");
    let resolve = |peer: IpAddr, lines: &[&str]| client_ip(peer, lines.iter().copied(), &trusted);
    assert_eq!(resolve(ip("203.0.113.9"), &["198.51.100.7"]), ip("203.0.113.9"), "an untrusted peer is the client");
    assert_eq!(resolve(proxy, &["198.51.100.7"]), ip("198.51.100.7"));
    assert_eq!(resolve(proxy, &["1.1.1.1, 198.51.100.7, 10.0.0.9"]), ip("198.51.100.7"), "the rightmost untrusted hop");
    assert_eq!(resolve(proxy, &["1.1.1.1", "198.51.100.7"]), ip("198.51.100.7"), "a later line is nearer the proxy");
    assert_eq!(resolve(proxy, &["198.51.100.7, junk"]), proxy, "an unparsable first untrusted hop: the peer");
    assert_eq!(resolve(proxy, &["1.1.1.1, unknown"]), proxy, "unknown is not skipped to reach a hop the client wrote");
    assert_eq!(resolve(proxy, &["1.1.1.1, garbage, 10.0.0.9"]), proxy, "garbage behind a trusted hop: the peer");
    assert_eq!(resolve(proxy, &["1.1.1.1, 198.51.100.7:5678"]), ip("198.51.100.7"), "ip:port loses its port");
    assert_eq!(resolve(proxy, &["1.1.1.1, [2001:db8::1]:443"]), ip("2001:db8::1"), "[v6]:port loses port and brackets");
    assert_eq!(resolve(proxy, &["1.1.1.1, [2001:db8::1]"]), ip("2001:db8::1"), "[v6] loses its brackets");
    assert_eq!(resolve(proxy, &["1.1.1.1, 2001:db8::1"]), ip("2001:db8::1"), "a bare v6 hop");
    assert_eq!(resolve(proxy, &["10.0.0.9:80"]), proxy, "a trusted hop with a port is still trusted");
    assert_eq!(resolve(proxy, &["1.1.1.1", "unknown"]), proxy, "a spoofed earlier line is never chosen");
    assert_eq!(resolve(proxy, &["10.0.0.9"]), proxy, "only trusted hops: the peer");
    assert_eq!(resolve(proxy, &[]), proxy);
    assert_eq!(resolve(ip("::ffff:10.0.0.5"), &["198.51.100.7"]), ip("198.51.100.7"), "a v4-mapped peer is v4");
}
