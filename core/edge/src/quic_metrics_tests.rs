use super::*;

use std::net::SocketAddr;
use std::sync::Arc;

use prometheus::{Encoder, Registry, TextEncoder};

use crate::{Client, ClientPlaneClient, ClientPlaneServer, DevCA, Server};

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

/// The value of the series `name` with exactly the label set `labels` in a rendered
/// scrape, whatever order the encoder writes the labels in.
fn value(text: &str, name: &str, labels: &[(&str, &str)]) -> Option<u64> {
    let mut want: Vec<String> = labels.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
    want.sort();
    text.lines().find_map(|line| {
        let (series, value) = line.rsplit_once(' ')?;
        let inner = series.strip_prefix(name)?.strip_prefix('{')?.strip_suffix('}')?;
        let mut got: Vec<String> = inner.split(',').map(str::to_string).collect();
        got.sort();
        (got == want).then(|| value.parse().unwrap())
    })
}

#[test]
fn collectors_render_every_series_for_every_role() {
    let text = render(collectors());
    for role in ["client", "edge"] {
        for name in [
            "edge_quic_udp_recv_buffer_bytes",
            "edge_quic_udp_send_buffer_bytes",
            "edge_quic_lost_packets_total",
            "edge_quic_congestion_events_total",
            "edge_quic_udp_send_ios_total",
        ] {
            assert!(
                value(&text, name, &[("role", role)]).is_some(),
                "missing {name} {role} in:\n{text}"
            );
        }
        for dir in ["tx", "rx"] {
            let labels = [("role", role), ("dir", dir)];
            assert!(
                value(&text, "edge_quic_udp_datagrams_total", &labels).is_some(),
                "{role} {dir}: {text}"
            );
            for (frame, _) in FRAMES {
                let labels = [("role", role), ("dir", dir), ("frame", frame)];
                assert!(
                    value(&text, "edge_quic_frames_total", &labels).is_some(),
                    "{frame} {role} {dir}: {text}"
                );
            }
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

// FRAMES is a hand list of quinn's `FrameStats` fields, and `FrameStats` is
// `#[non_exhaustive]`: a quinn-proto bump that adds a frame type still compiles. quinn's
// own Debug output names one field per frame type (upper case, `ACK` for `acks`), so
// every name there must have its FRAMES entry, and FRAMES must hold nothing else.
#[test]
fn frames_table_covers_every_quinn_frame_stats_field() {
    let debug = format!("{:?}", quinn::FrameStats::default());
    let inner = debug
        .strip_prefix("FrameStats { ")
        .and_then(|s| s.strip_suffix(" }"))
        .unwrap_or_else(|| panic!("unexpected FrameStats Debug shape: {debug}"));
    let quinn_frames: Vec<String> = inner
        .split(", ")
        .map(|f| f.split(':').next().unwrap().to_lowercase())
        .collect();
    for frame in &quinn_frames {
        assert!(
            FRAMES.iter().any(|(label, _)| label == frame),
            "quinn FrameStats field {frame} has no FRAMES entry, so it is not exported: {debug}"
        );
    }
    assert_eq!(
        quinn_frames.len(),
        FRAMES.len(),
        "FRAMES has entries quinn's FrameStats lacks: {debug}"
    );
}

/// A private ledger's scrape: every per-connection series of role `edge`.
fn scrape(ledger: &'static Ledger) -> String {
    render(vec![Box::new(ConnCollector::new(vec![(Role::Edge, ledger)]))])
}

fn datagrams(text: &str, dir: &str) -> u64 {
    value(text, "edge_quic_udp_datagrams_total", &[("role", "edge"), ("dir", dir)]).unwrap()
}

fn frames(text: &str, dir: &str, frame: &str) -> u64 {
    value(
        text,
        "edge_quic_frames_total",
        &[("role", "edge"), ("dir", dir), ("frame", frame)],
    )
    .unwrap()
}

// A ledger of this test's own (no process-global delta another test could move) over a
// real internal connection: a scrape reads the live connection's current stats, the
// end moves its final stats into the ended totals, and after that the value stays put
// while the still-open connection keeps sending (counted once, not live and ended both).
#[tokio::test]
async fn a_live_connection_counts_at_scrape_and_its_end_freezes_it_once() {
    let ledger: &'static Ledger = Box::leak(Box::new(Ledger::new()));
    let sent = || datagrams(&scrape(ledger), "tx");
    let ca = DevCA::generate().unwrap();
    let mut srv = Server::new();
    srv.handle("echo", Arc::new(|payload| Box::pin(async move { Ok(payload) })));
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let running = srv.listen(loopback, &ca).unwrap();
    let client = Client::dial(running.local_addr(), &ca).await.unwrap();

    let end = ConnEnd::on(ledger, client.connection());
    let opened = sent();
    assert!(
        opened >= 1,
        "the handshake's datagrams must show while the connection is live"
    );
    client.call_raw("echo", br#"{}"#).await.unwrap();
    let live = sent();
    assert!(
        live > opened,
        "a scrape must read the live connection's current stats ({live} vs {opened})"
    );

    let id = end.id();
    drop(end);
    assert!(!ledger.is_live(id), "the ended connection must leave the live set");
    let ended = scrape(ledger);
    assert!(
        datagrams(&ended, "tx") >= live,
        "the ended totals must keep the connection's stats"
    );
    client.call_raw("echo", br#"{}"#).await.unwrap();
    assert_eq!(
        scrape(ledger),
        ended,
        "an ended connection is frozen at its end, counted once"
    );
    running.close();
}

// Over a real client connection, `CALLS` calls each send a request and receive a
// response on a stream of their own, so this side's datagrams and `stream` frames grow
// by at least `CALLS` each way (an ACK may share a datagram, never replace one), and
// the values stay once the connection ends. The ledger is this test's own and holds
// only the client's connection, so no parallel test moves it.
#[tokio::test]
async fn client_plane_calls_count_datagrams_and_stream_frames_both_ways() {
    const CALLS: u64 = 5;
    let ledger: &'static Ledger = Box::leak(Box::new(Ledger::new()));
    let ca = DevCA::generate().unwrap();
    let srv = ClientPlaneServer::new();
    srv.set_handler(Arc::new(|_method, _token, _key, payload| {
        Box::pin(async move { Ok(payload) })
    }));
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let running = srv.listen(loopback, ca.server_tls_public().unwrap()).unwrap();
    let client = ClientPlaneClient::dial(running.local_addr(), "localhost", &ca.trust_anchor())
        .await
        .unwrap();

    let end = ConnEnd::on(ledger, client.connection());
    let before = scrape(ledger);
    for _ in 0..CALLS {
        client.call("echo", None, None, br#"{}"#).await.unwrap();
    }
    let after = scrape(ledger);
    for dir in ["tx", "rx"] {
        let (b, a) = (datagrams(&before, dir), datagrams(&after, dir));
        assert!(
            a >= b + CALLS,
            "{dir} datagrams grew by less than {CALLS} calls ({b} -> {a})"
        );
        let (b, a) = (frames(&before, dir, "stream"), frames(&after, dir, "stream"));
        assert!(
            a >= b + CALLS,
            "{dir} stream frames grew by less than {CALLS} calls ({b} -> {a})"
        );
    }

    drop(end);
    let ended = scrape(ledger);
    for dir in ["tx", "rx"] {
        assert!(
            datagrams(&ended, dir) >= datagrams(&after, dir),
            "{dir} datagrams dropped at the end"
        );
        assert!(
            frames(&ended, dir, "stream") >= frames(&after, dir, "stream"),
            "{dir} stream frames dropped"
        );
    }
    client.close();
    running.shutdown(std::time::Duration::from_secs(30)).await;
}

fn boxed(counters: Vec<NetnsUdpCounter>) -> Vec<Box<dyn Collector>> {
    counters
        .into_iter()
        .map(|c| Box::new(c) as Box<dyn Collector>)
        .collect()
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
