//! Client-IP table tests, ported from Go's `httpmw_test.go`
//! (`TestClientIP_AntiSpoof`, `TestClientIP_UntrustedRemoteAddrIgnoresXFF`) plus
//! `ParseCIDRs` coverage and the malformed-hop refinement.

use super::*;
use std::net::{IpAddr, Ipv4Addr};

fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

#[test]
fn parse_cidrs_skips_blanks_and_accepts_cidr_and_bare_ip() {
    assert!(parse_cidrs("").unwrap().is_empty());
    assert!(parse_cidrs("  , ,  ").unwrap().is_empty());
    let nets = parse_cidrs("10.0.0.0/8, 192.168.1.5").unwrap();
    assert_eq!(nets.len(), 2);
    assert!(is_trusted(v4(10, 1, 2, 3), &nets), "inside the /8");
    assert!(is_trusted(v4(192, 168, 1, 5), &nets), "bare IP -> host /32");
    assert!(!is_trusted(v4(192, 168, 1, 6), &nets), "outside the /32");
}

#[test]
fn parse_cidrs_rejects_garbage() {
    assert!(parse_cidrs("not-an-ip").is_err());
    assert!(parse_cidrs("10.0.0.0/8, nonsense").is_err());
}

#[test]
fn anti_spoof_takes_rightmost_untrusted_hop() {
    // Go TestClientIP_AntiSpoof case 1: RemoteAddr is a trusted proxy; XFF ends with a
    // trusted hop appended by the proxy. The attacker-controlled left (1.2.3.4) must be
    // IGNORED; we take the rightmost UNTRUSTED hop.
    let trusted = parse_cidrs("10.0.0.0/8").unwrap();
    let got = client_ip(v4(10, 0, 0, 1), ["1.2.3.4, 203.0.113.7, 10.0.0.9"], &trusted);
    assert_eq!(got, v4(203, 0, 113, 7), "must not be 1.2.3.4");
}

#[test]
fn every_xff_line_is_one_chain_and_the_forged_first_line_never_decides() {
    // A trusted proxy appended the real client as its own line; the client forged the
    // first line. Reading only the first line would key the client by its forgery.
    let trusted = parse_cidrs("10.0.0.0/8").unwrap();
    let proxy = v4(10, 0, 0, 1);
    let got = client_ip(proxy, ["1.2.3.4, 5.6.7.8", "203.0.113.7", "10.0.0.9"], &trusted);
    assert_eq!(got, v4(203, 0, 113, 7));
    let got = client_ip(proxy, ["1.2.3.4", "203.0.113.7, 10.0.0.9"], &trusted);
    assert_eq!(got, v4(203, 0, 113, 7), "the lines are walked last to first");
    assert_eq!(client_ip(proxy, ["203.0.113.7", "garbage"], &trusted), proxy, "a bad last line stops the walk");
}

#[test]
fn all_trusted_xff_returns_the_peer_and_never_reads_x_real_ip() {
    // Every hop is trusted: the client is the peer. X-Real-IP is client-controlled and
    // is not an input at all.
    let trusted = parse_cidrs("10.0.0.0/8").unwrap();
    let got = client_ip(v4(10, 0, 0, 1), ["10.0.0.5, 10.0.0.9"], &trusted);
    assert_eq!(got, v4(10, 0, 0, 1));
}

#[test]
fn untrusted_remote_ignores_forwarding_headers() {
    // Go TestClientIP_UntrustedRemoteAddrIgnoresXFF: RemoteAddr is NOT trusted, so the
    // spoofable forwarding headers are ignored entirely.
    let trusted = parse_cidrs("10.0.0.0/8").unwrap();
    let got = client_ip(v4(203, 0, 113, 50), ["1.2.3.4"], &trusted);
    assert_eq!(got, v4(203, 0, 113, 50));
}

#[test]
fn no_xff_line_falls_back_to_remote() {
    let trusted = parse_cidrs("10.0.0.0/8").unwrap();
    assert_eq!(client_ip(v4(10, 0, 0, 1), [], &trusted), v4(10, 0, 0, 1));
}

#[test]
fn unparsable_first_untrusted_hop_is_the_peer_never_a_hop_further_left() {
    // The first hop left of the trusted ones is the client's own: when it does not
    // parse, walking on would let the client plant the address it is keyed by.
    let trusted = parse_cidrs("10.0.0.0/8").unwrap();
    let proxy = v4(10, 0, 0, 1);
    let resolve = |xff: &str| client_ip(proxy, [xff], &trusted);
    assert_eq!(resolve("203.0.113.7, garbage"), proxy, "garbage is not skipped");
    assert_eq!(resolve("203.0.113.7, unknown, 10.0.0.9"), proxy, "unknown behind a trusted hop");
    assert_eq!(resolve("203.0.113.7,"), proxy, "a trailing comma is an empty hop");
    assert_eq!(resolve("203.0.113.7, , 10.0.0.9"), proxy, "an empty hop in the middle");
    assert_eq!(resolve(""), proxy, "an empty header");
}

#[test]
fn hops_lose_port_and_brackets_and_v4_mapped_is_v4() {
    let trusted = parse_cidrs("10.0.0.0/8").unwrap();
    let proxy = v4(10, 0, 0, 1);
    let resolve = |xff: &str| client_ip(proxy, [xff], &trusted);
    let v6: IpAddr = "2001:db8::1".parse().unwrap();
    assert_eq!(resolve("1.1.1.1, 203.0.113.7:5678"), v4(203, 0, 113, 7), "ip:port");
    assert_eq!(resolve("1.1.1.1, [2001:db8::1]:443"), v6, "[v6]:port");
    assert_eq!(resolve("1.1.1.1, [2001:db8::1]"), v6, "[v6]");
    assert_eq!(resolve("1.1.1.1, 10.0.0.9:80"), v4(1, 1, 1, 1), "a trusted hop with a port is trusted");
    assert_eq!(resolve("::ffff:203.0.113.7"), v4(203, 0, 113, 7), "a v4-mapped hop is v4");
    let mapped_proxy: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
    assert_eq!(client_ip(mapped_proxy, ["203.0.113.7"], &trusted), v4(203, 0, 113, 7));
    let mapped_peer: IpAddr = "::ffff:203.0.113.50".parse().unwrap();
    assert_eq!(client_ip(mapped_peer, [], &trusted), v4(203, 0, 113, 50), "the peer is canonical");
}

#[test]
fn no_trusted_set_means_remote_is_authoritative() {
    // With an empty trusted set, the direct peer is never a trusted proxy, so XFF is
    // always ignored — the split-peer / no-proxy default.
    let trusted: Vec<ipnet::IpNet> = vec![];
    let got = client_ip(v4(203, 0, 113, 9), ["1.2.3.4"], &trusted);
    assert_eq!(got, v4(203, 0, 113, 9));
}
