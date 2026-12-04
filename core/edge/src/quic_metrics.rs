//! The QUIC transport's Prometheus series, so a load run can tell kernel drops from late
//! drivers from real loss without a profiler. Process-global (every endpoint in the
//! process feeds one set); `app::run` registers [`collectors`] into the process's
//! private registry (this crate must not depend on `core/metrics`). Series, all but the
//! last labeled `{role}` (`player` = the player plane server, `edge` = the internal
//! edge server and client):
//! - `edge_quic_udp_recv_buffer_bytes` / `edge_quic_udp_send_buffer_bytes`: the
//!   effective UDP buffer the kernel granted the role's last bound endpoint,
//! - `edge_quic_lost_packets_total` / `edge_quic_congestion_events_total`: summed from
//!   `quinn::Connection::stats()` when a connection ends (only this side's sent packets),
//! - `edge_quic_connections_ended_total`: the connections those sums cover,
//! - `netns_udp_rcvbuf_errors_total` (Linux only): `Udp: RcvbufErrors` from
//!   `/proc/net/snmp`, read at scrape time. It counts the whole network namespace
//!   (every IPv4 UDP socket in it), not this process.

use std::path::PathBuf;
use std::sync::OnceLock;

use prometheus::core::{Collector, Desc};
use prometheus::proto::MetricFamily;
use prometheus::{IntCounter, IntCounterVec, IntGaugeVec, Opts};

/// The endpoint role a series is labeled with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Player,
    Edge,
}

impl Role {
    const ALL: [Role; 2] = [Role::Player, Role::Edge];

    fn label(self) -> &'static str {
        match self {
            Role::Player => "player",
            Role::Edge => "edge",
        }
    }
}

struct QuicMetrics {
    recv_buffer: IntGaugeVec,
    send_buffer: IntGaugeVec,
    lost_packets: IntCounterVec,
    congestion_events: IntCounterVec,
    connections_ended: IntCounterVec,
}

fn quic_metrics() -> &'static QuicMetrics {
    static METRICS: OnceLock<QuicMetrics> = OnceLock::new();
    METRICS.get_or_init(QuicMetrics::new)
}

impl QuicMetrics {
    fn new() -> QuicMetrics {
        let gauge = |name: &str, help: &str| {
            IntGaugeVec::new(Opts::new(name, help), &["role"]).expect("valid quic gauge")
        };
        let counter = |name: &str, help: &str| {
            IntCounterVec::new(Opts::new(name, help), &["role"]).expect("valid quic counter")
        };
        let m = QuicMetrics {
            recv_buffer: gauge(
                "edge_quic_udp_recv_buffer_bytes",
                "Effective UDP receive buffer of the role's last bound QUIC endpoint.",
            ),
            send_buffer: gauge(
                "edge_quic_udp_send_buffer_bytes",
                "Effective UDP send buffer of the role's last bound QUIC endpoint.",
            ),
            lost_packets: counter(
                "edge_quic_lost_packets_total",
                "Packets this side sent and declared lost, summed at connection end.",
            ),
            congestion_events: counter(
                "edge_quic_congestion_events_total",
                "Congestion events on this side's sending path, summed at connection end.",
            ),
            connections_ended: counter(
                "edge_quic_connections_ended_total",
                "QUIC connections whose stats were summed into the loss and congestion totals.",
            ),
        };
        // Every role's series exists from the first scrape, zero until it moves.
        for role in Role::ALL {
            let l = [role.label()];
            m.recv_buffer.with_label_values(&l);
            m.send_buffer.with_label_values(&l);
            m.lost_packets.with_label_values(&l);
            m.congestion_events.with_label_values(&l);
            m.connections_ended.with_label_values(&l);
        }
        m
    }
}

/// The collectors `app::run` hands to `core/metrics::register` (once per process).
pub fn collectors() -> Vec<Box<dyn Collector>> {
    let m = quic_metrics();
    #[allow(unused_mut)]
    let mut out: Vec<Box<dyn Collector>> = vec![
        Box::new(m.recv_buffer.clone()),
        Box::new(m.send_buffer.clone()),
        Box::new(m.lost_packets.clone()),
        Box::new(m.congestion_events.clone()),
        Box::new(m.connections_ended.clone()),
    ];
    #[cfg(target_os = "linux")]
    out.push(Box::new(NetnsUdpRcvbufErrors::new(PathBuf::from("/proc/net/snmp"))));
    out
}

/// Records the effective UDP buffer sizes of a freshly bound endpoint.
pub(crate) fn record_udp_buffers(role: Role, recv: usize, send: usize) {
    let m = quic_metrics();
    let l = [role.label()];
    m.recv_buffer.with_label_values(&l).set(i64::try_from(recv).unwrap_or(i64::MAX));
    m.send_buffer.with_label_values(&l).set(i64::try_from(send).unwrap_or(i64::MAX));
}

/// Adds one connection's final stats to its role's totals.
pub(crate) fn record_connection_end(role: Role, stats: &quinn::ConnectionStats) {
    let m = quic_metrics();
    let l = [role.label()];
    m.lost_packets.with_label_values(&l).inc_by(stats.path.lost_packets);
    m.congestion_events.with_label_values(&l).inc_by(stats.path.congestion_events);
    m.connections_ended.with_label_values(&l).inc();
}

#[cfg(test)]
pub(crate) fn connections_ended(role: Role) -> u64 {
    quic_metrics().connections_ended.with_label_values(&[role.label()]).get()
}

/// Held for a connection's life on our side; its drop (a normal return, a shutdown
/// abort or a panic unwind alike) sums the connection's stats into the role's totals.
pub(crate) struct ConnEnd {
    conn: quinn::Connection,
    role: Role,
}

impl ConnEnd {
    pub(crate) fn new(conn: &quinn::Connection, role: Role) -> ConnEnd {
        ConnEnd { conn: conn.clone(), role }
    }
}

impl Drop for ConnEnd {
    fn drop(&mut self) {
        record_connection_end(self.role, &self.conn.stats());
    }
}

/// `netns_udp_rcvbuf_errors_total`: the `Udp: RcvbufErrors` field of an snmp file,
/// read on every scrape. Absent from the scrape when the file can't be read or parsed.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct NetnsUdpRcvbufErrors {
    path: PathBuf,
    opts: Opts,
    desc: IntCounter,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl NetnsUdpRcvbufErrors {
    pub(crate) fn new(path: PathBuf) -> NetnsUdpRcvbufErrors {
        let opts = Opts::new(
            "netns_udp_rcvbuf_errors_total",
            "UDP datagrams the kernel dropped on a full receive buffer, across the whole \
             network namespace (/proc/net/snmp Udp RcvbufErrors), not only this process.",
        );
        let desc = IntCounter::with_opts(opts.clone()).expect("valid rcvbuf counter");
        NetnsUdpRcvbufErrors { path, opts, desc }
    }
}

impl Collector for NetnsUdpRcvbufErrors {
    fn desc(&self) -> Vec<&Desc> {
        self.desc.desc()
    }

    fn collect(&self) -> Vec<MetricFamily> {
        let Some(value) = std::fs::read_to_string(&self.path).ok().and_then(|s| udp_rcvbuf_errors(&s))
        else {
            return Vec::new();
        };
        let counter = IntCounter::with_opts(self.opts.clone()).expect("valid rcvbuf counter");
        counter.inc_by(value);
        counter.collect()
    }
}

/// `RcvbufErrors` from the `Udp:` header/value line pair of `/proc/net/snmp`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn udp_rcvbuf_errors(snmp: &str) -> Option<u64> {
    let mut udp = snmp.lines().filter(|l| l.starts_with("Udp:"));
    let header = udp.next()?;
    let values = udp.next()?;
    let col = header.split_whitespace().position(|f| f == "RcvbufErrors")?;
    values.split_whitespace().nth(col)?.parse().ok()
}

#[cfg(test)]
#[path = "quic_metrics_tests.rs"]
mod tests;
