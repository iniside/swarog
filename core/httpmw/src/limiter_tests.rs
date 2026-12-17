//! Limiter unit tests: burst-then-block (rate-0 determinism, Go's
//! `TestRateLimit_AllowsBurstThenBlocks` at the bucket level), per-IP isolation,
//! refill, and idle eviction (Go's `TestEvictIdle`).

use super::*;
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

fn ip(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

#[test]
fn allows_exactly_burst_then_denies_with_zero_rate() {
    // rate 0 so no tokens refill: exactly `burst` pass, then denied (the determinism
    // trick Go's test uses).
    let burst = 3;
    let lim = IpLimiter::new("test", 0.0, burst);
    let who = ip(9, 9, 9, 9);
    for i in 0..burst {
        assert!(lim.allow(who), "request {i} within burst should pass");
    }
    assert!(!lim.allow(who), "burst+1 should be denied");
}

#[test]
fn zero_burst_denies_everything() {
    let lim = IpLimiter::new("test", 0.0, 0);
    assert!(!lim.allow(ip(9, 9, 9, 9)));
}

#[test]
fn positive_rate_zero_burst_still_denies_everything() {
    // Regression pin for Step 13 / DEFECT 1: the mechanism itself stays dumb (a
    // capacity-0 bucket denies unconditionally regardless of refill rate) — the
    // pair-policy gate belongs to `core/app::env_rate_pair`, not here. A nonzero
    // rate must not accidentally let a zero-capacity bucket admit anything.
    let lim = IpLimiter::new("test", 100.0, 0);
    let who = ip(9, 9, 9, 8);
    assert!(!lim.allow(who));
    assert!(!lim.allow(who));
}

#[test]
fn buckets_are_per_ip() {
    let lim = IpLimiter::new("test", 0.0, 1);
    let a = ip(1, 1, 1, 1);
    let b = ip(2, 2, 2, 2);
    assert!(lim.allow(a));
    assert!(!lim.allow(a), "a is exhausted");
    assert!(lim.allow(b), "b has its own fresh bucket");
}

#[test]
fn an_ipv6_slash_64_is_one_bucket_and_v4_mapped_is_its_v4_address() {
    let lim = IpLimiter::new("test", 0.0, 1);
    let v6 = |text: &str| text.parse::<IpAddr>().unwrap();
    assert!(lim.allow(v6("2001:db8:1:2::1")));
    assert!(
        !lim.allow(v6("2001:db8:1:2:ffff:ffff:ffff:ffff")),
        "another address in the same /64"
    );
    assert!(lim.allow(v6("2001:db8:1:3::1")), "the next /64 has its own bucket");
    assert_eq!(lim.bucket_count(), 2);
    assert!(lim.allow(ip(192, 0, 2, 1)));
    assert!(
        !lim.allow(v6("::ffff:192.0.2.1")),
        "a v4-mapped address is its v4 address"
    );
    assert!(lim.allow(ip(192, 0, 2, 2)), "IPv4 stays per address");
    assert_eq!(lim.bucket_count(), 4);
}

#[test]
fn refills_over_time() {
    // rate 100/s, burst 1: spend it, then after ~50ms a token is back (100/s refills 1
    // token in 10ms, so 50ms is comfortably enough — not timing-fragile).
    let lim = IpLimiter::new("test", 100.0, 1);
    let who = ip(3, 3, 3, 3);
    assert!(lim.allow(who));
    assert!(!lim.allow(who));
    std::thread::sleep(Duration::from_millis(50));
    assert!(lim.allow(who), "bucket should refill after a pause");
}

#[test]
fn evict_idle_reaps_only_stale_buckets() {
    // Go's TestEvictIdle: backdate one visitor beyond the window, keep the other fresh.
    let lim = IpLimiter::new("test", 1.0, 1);
    let stale = ip(1, 1, 1, 1);
    let fresh = ip(2, 2, 2, 2);
    lim.allow(stale);
    lim.allow(fresh);
    lim.backdate(stale, EVICT_AFTER + Duration::from_secs(60));

    lim.evict_idle(Instant::now());

    assert!(!lim.has_bucket(stale), "stale visitor should have been evicted");
    assert!(lim.has_bucket(fresh), "fresh visitor should remain");
    assert_eq!(lim.bucket_count(), 1);
}

#[test]
fn visitor_cap_rejects_only_new_ips_until_reaper_frees_space() {
    let before = table_saturated_total().with_label_values(&["saturation_test"]).get();
    let lim = IpLimiter::with_max_visitors("saturation_test", 0.0, 2, 2);
    let existing = ip(1, 1, 1, 1);
    let stale = ip(2, 2, 2, 2);
    let newcomer = ip(3, 3, 3, 3);

    assert!(lim.allow(existing));
    assert!(lim.allow(stale));
    assert_eq!(lim.bucket_count(), 2);

    // Existing entries still consult their bucket at capacity. A new address is
    // rejected without insertion, so the table cannot grow beyond its immutable cap.
    assert!(lim.allow(existing));
    assert!(!lim.allow(newcomer));
    assert!(!lim.has_bucket(newcomer));
    assert_eq!(lim.bucket_count(), 2);
    assert_eq!(
        table_saturated_total().with_label_values(&["saturation_test"]).get(),
        before + 1
    );

    // Capacity is recovered only by the existing reaper path.
    lim.backdate(stale, EVICT_AFTER + Duration::from_secs(1));
    lim.evict_idle(Instant::now());
    assert_eq!(lim.bucket_count(), 1);
    assert!(lim.allow(newcomer));
    assert!(lim.has_bucket(newcomer));
    assert_eq!(lim.bucket_count(), 2);
}

/// Two limiters share one counter FAMILY but not one series: saturating `push_invoke` moves
/// only its own `limiter` label, and saturating `http` moves only its own. With a single
/// unlabelled counter (the shape before the `limiter` label) the other limiter's series would
/// move too, and push-invoke saturation would read as HTTP saturation.
#[test]
fn saturating_one_limiter_moves_only_its_own_labelled_series() {
    let series = |name: &str| table_saturated_total().with_label_values(&[name]).get();
    let push = IpLimiter::with_max_visitors("push_invoke", 0.0, 1, 1);
    let http = IpLimiter::with_max_visitors("http", 0.0, 1, 1);
    let (push_before, http_before) = (series("push_invoke"), series("http"));

    assert!(push.allow(ip(1, 1, 1, 1)), "the one visitor slot is taken");
    assert!(!push.allow(ip(2, 2, 2, 2)), "a second IP is refused at the cap");
    assert!(!push.allow(ip(3, 3, 3, 3)));
    assert_eq!(
        series("push_invoke"),
        push_before + 2,
        "push_invoke counted its own refusals"
    );
    assert_eq!(series("http"), http_before, "the http series did not move");

    assert!(http.allow(ip(1, 1, 1, 1)));
    assert!(!http.allow(ip(2, 2, 2, 2)));
    assert_eq!(series("http"), http_before + 1);
    assert_eq!(
        series("push_invoke"),
        push_before + 2,
        "and push_invoke did not move for http"
    );
}

#[test]
fn would_allow_peeks_without_spending_or_creating_a_bucket() {
    let lim = IpLimiter::with_max_visitors("test", 1.0, 1, 1);
    let who = ip(4, 4, 4, 4);
    let t0 = Instant::now();
    assert!(lim.would_allow_at(who, t0));
    assert!(lim.would_allow_at(who, t0), "a peek spends nothing");
    assert!(!lim.has_bucket(who), "a peek creates no bucket");
    assert!(lim.allow_at(who, t0));
    assert!(!lim.would_allow_at(who, t0), "the bucket is empty");
    assert!(!lim.allow_at(who, t0), "and allow agrees");
    assert!(
        lim.would_allow_at(who, t0 + Duration::from_secs(1)),
        "a second's refill"
    );
    assert!(
        !lim.would_allow_at(ip(5, 5, 5, 5), t0),
        "a new IP at the visitor cap, as allow refuses it"
    );
    assert!(
        !IpLimiter::new("test", 1.0, 0).would_allow_at(who, t0),
        "a zero burst admits nothing"
    );
}
