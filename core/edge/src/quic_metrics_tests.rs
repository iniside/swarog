use super::*;

use prometheus::{Encoder, Registry, TextEncoder};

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
        "edge_quic_connections_ended_total",
    ] {
        for role in ["player", "edge"] {
            let series = format!("{name}{{role=\"{role}\"}}");
            assert!(text.contains(&series), "missing {series} in:\n{text}");
        }
    }
    // Read live from /proc at scrape time on Linux; no such source elsewhere.
    assert_eq!(text.contains("netns_udp_rcvbuf_errors_total"), cfg!(target_os = "linux"), "{text}");
}

#[test]
fn rcvbuf_collector_renders_the_snmp_value_and_is_absent_without_a_source() {
    let path = std::env::temp_dir().join(format!("edge-quic-snmp-{}", std::process::id()));
    std::fs::write(&path, SNMP).unwrap();
    let text = render(vec![Box::new(NetnsUdpRcvbufErrors::new(path.clone()))]);
    std::fs::remove_file(&path).unwrap();
    assert!(text.contains("netns_udp_rcvbuf_errors_total 37"), "{text}");
    assert!(text.contains("whole network namespace"), "{text}");

    let missing = std::env::temp_dir().join("edge-quic-snmp-does-not-exist");
    let text = render(vec![Box::new(NetnsUdpRcvbufErrors::new(missing))]);
    assert!(!text.contains("netns_udp_rcvbuf_errors_total"), "{text}");
}

#[test]
fn udp_rcvbuf_errors_reads_the_udp_pair_not_udplite() {
    assert_eq!(udp_rcvbuf_errors(SNMP), Some(37));
    assert_eq!(udp_rcvbuf_errors("Ip: Forwarding\nIp: 1\n"), None);
    assert_eq!(udp_rcvbuf_errors("Udp: InDatagrams RcvbufErrors\n"), None);
}
