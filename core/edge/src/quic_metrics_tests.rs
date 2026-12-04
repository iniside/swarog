use super::*;

use std::net::SocketAddr;
use std::sync::Arc;

use prometheus::{Encoder, Registry, TextEncoder};

use crate::{Client, DevCA, Server};

const SNMP: &str = "\
Ip: Forwarding DefaultTTL InReceives
Ip: 1 64 1000
Udp: InDatagrams NoPorts InErrors OutDatagrams RcvbufErrors SndbufErrors InCsumErrors IgnoredMulti MemErrors
Udp: 5000 3 41 4900 37 2 0 0 0
UdpLite: InDatagrams NoPorts InErrors OutDatagrams RcvbufErrors SndbufErrors InCsumErrors IgnoredMulti MemErrors
UdpLite: 0 0 0 0 9 0 0 0 0
";

fn render(collectors: Vec<Box<dyn Collector>>) -> String {
    let registry = Registry::new();
    for c in collectors {
        registry.register(c).unwrap();
    }
    let mut buf = Vec::new();
    TextEncoder::new().encode(&registry.gather(), &mut buf).unwrap();
    String::from_utf8(buf).unwrap()
}

#[test]
fn collectors_render_every_series_for_every_role() {
    let text = render(collectors());
    for name in [
        "edge_quic_udp_recv_buffer_bytes",
        "edge_quic_udp_send_buffer_bytes",
        "edge_quic_lost_packets_total",
        "edge_quic_congestion_events_total",
    ] {
        for role in ["player", "edge"] {
            let series = format!("{name}{{role=\"{role}\"}}");
            assert!(text.contains(&series), "missing {series} in:\n{text}");
        }
    }
    // Read live from /proc at scrape time on Linux; no such source elsewhere.
    for name in [
        "netns_udp_rcvbuf_errors_total",
        "netns_udp_in_datagrams_total",
        "netns_udp_out_datagrams_total",
    ] {
        assert_eq!(text.contains(name), cfg!(target_os = "linux"), "{name}: {text}");
    }
}

/// The value of `name{role="edge"}` in a rendered scrape.
fn edge_value(text: &str, name: &str) -> u64 {
    let prefix = format!("{name}{{role=\"edge\"}} ");
    let line = text.lines().find(|l| l.starts_with(&prefix)).unwrap_or_else(|| panic!("no {prefix} in:\n{text}"));
    line[prefix.len()..].parse().unwrap()
}

/// Datagrams sent and received: values every real connection moves, unlike loss and
/// congestion, which stay zero on loopback. The ledger logic under test is the same.
fn datagrams(stats: &quinn::ConnectionStats) -> [u64; 2] {
    [stats.udp_tx.datagrams, stats.udp_rx.datagrams]
}

// A ledger of this test's own (no process-global delta another test could move) over a
// real internal connection: a scrape reads the live connection's current stats, the
// end moves its final stats into the ended totals, and after that the value stays put
// while the still-open connection keeps sending (counted once, not live and ended both).
#[tokio::test]
async fn a_live_connection_counts_at_scrape_and_its_end_freezes_it_once() {
    let ledger: &'static Ledger = Box::leak(Box::new(Ledger::new(datagrams)));
    let scrape = || {
        let text = render(vec![Box::new(LossCollector::new(vec![(Role::Edge, ledger)]))]);
        edge_value(&text, "edge_quic_lost_packets_total")
    };
    let ca = DevCA::generate().unwrap();
    let mut srv = Server::new();
    srv.handle("echo", Arc::new(|payload| Box::pin(async move { Ok(payload) })));
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let running = srv.listen(loopback, &ca).unwrap();
    let client = Client::dial(running.local_addr(), &ca).await.unwrap();

    let end = ConnEnd::on(ledger, client.connection());
    let opened = scrape();
    assert!(opened >= 1, "the handshake's datagrams must show while the connection is live");
    client.call_raw("echo", br#"{}"#).await.unwrap();
    let live = scrape();
    assert!(live > opened, "a scrape must read the live connection's current stats ({live} vs {opened})");

    let id = end.id();
    drop(end);
    assert!(!ledger.is_live(id), "the ended connection must leave the live set");
    let ended = scrape();
    assert!(ended >= live, "the ended totals must keep the connection's stats ({ended} vs {live})");
    client.call_raw("echo", br#"{}"#).await.unwrap();
    assert_eq!(scrape(), ended, "an ended connection is frozen at its end, counted once");
    running.close();
}

fn boxed(counters: Vec<NetnsUdpCounter>) -> Vec<Box<dyn Collector>> {
    counters.into_iter().map(|c| Box::new(c) as Box<dyn Collector>).collect()
}

#[test]
fn netns_udp_collectors_render_the_snmp_values_and_are_absent_without_a_source() {
    let path = std::env::temp_dir().join(format!("edge-quic-snmp-{}", std::process::id()));
    std::fs::write(&path, SNMP).unwrap();
    let text = render(boxed(netns_udp_counters(path.clone())));
    std::fs::remove_file(&path).unwrap();
    assert!(text.contains("netns_udp_rcvbuf_errors_total 37"), "{text}");
    assert!(text.contains("netns_udp_in_datagrams_total 5000"), "{text}");
    assert!(text.contains("netns_udp_out_datagrams_total 4900"), "{text}");
    for name in [
        "netns_udp_rcvbuf_errors_total",
        "netns_udp_in_datagrams_total",
        "netns_udp_out_datagrams_total",
    ] {
        let help = text
            .lines()
            .find(|l| l.starts_with(&format!("# HELP {name} ")))
            .unwrap_or_else(|| panic!("no help for {name} in:\n{text}"));
        assert!(help.contains("whole network namespace"), "{help}");
    }

    let missing = std::env::temp_dir().join("edge-quic-snmp-does-not-exist");
    let text = render(boxed(netns_udp_counters(missing)));
    assert!(!text.contains("netns_udp_"), "{text}");
}

#[test]
fn udp_field_reads_the_udp_pair_not_udplite() {
    assert_eq!(udp_field(SNMP, "RcvbufErrors"), Some(37));
    assert_eq!(udp_field(SNMP, "InDatagrams"), Some(5000));
    assert_eq!(udp_field(SNMP, "OutDatagrams"), Some(4900));
    assert_eq!(udp_field(SNMP, "NoSuchField"), None);
    assert_eq!(udp_field("Ip: Forwarding\nIp: 1\n", "InDatagrams"), None);
    assert_eq!(udp_field("Udp: InDatagrams RcvbufErrors\n", "RcvbufErrors"), None);
}
