//! The QUIC transport's Prometheus series, so a load run can tell kernel drops from late
//! drivers from real loss without a profiler. Process-global (every endpoint in the
//! process feeds one set); `app::run` registers [`collectors`] into the process's
//! private registry (this crate must not depend on `core/metrics`). Series, all but the
//! last labeled `{role}` (`player` = the player plane server, `edge` = the internal
//! edge server and client):
//! - `edge_quic_udp_recv_buffer_bytes` / `edge_quic_udp_send_buffer_bytes`: the
//!   effective UDP buffer the kernel granted the role's last bound endpoint,
//! - `edge_quic_lost_packets_total` / `edge_quic_congestion_events_total`: this side's
//!   sent packets declared lost and its congestion events, from
//!   `quinn::Connection::stats()`. A scrape reads the role's [`Ledger`]: the totals of
//!   ended connections plus the current stats of every live one, so a connection still
//!   open at the last scrape (the internal client lives for the whole process) counts,
//! - `netns_udp_rcvbuf_errors_total`, `netns_udp_in_datagrams_total` and
//!   `netns_udp_out_datagrams_total` (Linux only): `Udp: RcvbufErrors`, `InDatagrams`
//!   and `OutDatagrams` from `/proc/net/snmp`, read at scrape time, so a load run can
//!   count packets per call. They count the whole network namespace (every IPv4 UDP
//!   socket in it), not this process.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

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
    player_conns: Ledger,
    edge_conns: Ledger,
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
        let m = QuicMetrics {
            recv_buffer: gauge(
                "edge_quic_udp_recv_buffer_bytes",
                "Effective UDP receive buffer of the role's last bound QUIC endpoint.",
            ),
            send_buffer: gauge(
                "edge_quic_udp_send_buffer_bytes",
                "Effective UDP send buffer of the role's last bound QUIC endpoint.",
            ),
            player_conns: Ledger::new(loss_and_congestion),
            edge_conns: Ledger::new(loss_and_congestion),
        };
        // Every role's series exists from the first scrape, zero until it moves.
        for role in Role::ALL {
            let l = [role.label()];
            m.recv_buffer.with_label_values(&l);
            m.send_buffer.with_label_values(&l);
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
        Box::new(LossCollector::new(vec![
            (Role::Player, &m.player_conns),
            (Role::Edge, &m.edge_conns),
        ])),
    ];
    #[cfg(target_os = "linux")]
    for c in netns_udp_counters(PathBuf::from("/proc/net/snmp")) {
        out.push(Box::new(c));
    }
    out
}

/// Records the effective UDP buffer sizes of a freshly bound endpoint.
pub(crate) fn record_udp_buffers(role: Role, recv: usize, send: usize) {
    let m = quic_metrics();
    let l = [role.label()];
    m.recv_buffer.with_label_values(&l).set(i64::try_from(recv).unwrap_or(i64::MAX));
    m.send_buffer.with_label_values(&l).set(i64::try_from(send).unwrap_or(i64::MAX));
}

/// The role's process-global connection ledger.
pub(crate) fn ledger(role: Role) -> &'static Ledger {
    let m = quic_metrics();
    match role {
        Role::Player => &m.player_conns,
        Role::Edge => &m.edge_conns,
    }
}

/// The two exported per-connection values: this side's lost packets and congestion events.
fn loss_and_congestion(stats: &quinn::ConnectionStats) -> [u64; 2] {
    [stats.path.lost_packets, stats.path.congestion_events]
}

/// One role's connections: the summed values of the ended ones and a handle to every
/// live one. One mutex covers both, so a connection's move from live to ended and a
/// scrape's sum never interleave: each connection is counted exactly once, live or ended.
pub(crate) struct Ledger {
    pick: fn(&quinn::ConnectionStats) -> [u64; 2],
    state: Mutex<LedgerState>,
}

#[derive(Default)]
struct LedgerState {
    next_id: u64,
    live: HashMap<u64, quinn::Connection>,
    ended: [u64; 2],
}

impl Ledger {
    pub(crate) fn new(pick: fn(&quinn::ConnectionStats) -> [u64; 2]) -> Ledger {
        Ledger { pick, state: Mutex::new(LedgerState::default()) }
    }

    // Nothing panics under the lock, but a drop guard must not panic on a poisoned one.
    fn state(&self) -> MutexGuard<'_, LedgerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self, conn: &quinn::Connection) -> u64 {
        let mut st = self.state();
        let id = st.next_id;
        st.next_id += 1;
        st.live.insert(id, conn.clone());
        id
    }

    fn end(&self, id: u64) {
        let mut st = self.state();
        if let Some(conn) = st.live.remove(&id) {
            let last = (self.pick)(&conn.stats());
            st.ended[0] += last[0];
            st.ended[1] += last[1];
        }
    }

    /// Ended totals plus every live connection's current values. Runs on the scrape
    /// path; `stats()` only copies counters under the connection's own lock.
    pub(crate) fn totals(&self) -> [u64; 2] {
        let st = self.state();
        let mut sum = st.ended;
        for conn in st.live.values() {
            let now = (self.pick)(&conn.stats());
            sum[0] += now[0];
            sum[1] += now[1];
        }
        sum
    }

    #[cfg(test)]
    pub(crate) fn is_live(&self, id: u64) -> bool {
        self.state().live.contains_key(&id)
    }

    /// The remote ports of the live connections, so a test can find its own peer's.
    #[cfg(test)]
    pub(crate) fn live_remote_ports(&self) -> Vec<u16> {
        self.state().live.values().map(|c| c.remote_address().port()).collect()
    }
}

/// Held for a connection's life on our side: registers the connection in a ledger as
/// live, and its drop (a normal return, a shutdown abort or a panic unwind alike) moves
/// the connection's final values into the ledger's ended totals.
pub(crate) struct ConnEnd {
    ledger: &'static Ledger,
    id: u64,
}

impl ConnEnd {
    pub(crate) fn new(conn: &quinn::Connection, role: Role) -> ConnEnd {
        ConnEnd::on(ledger(role), conn)
    }

    pub(crate) fn on(ledger: &'static Ledger, conn: &quinn::Connection) -> ConnEnd {
        ConnEnd { ledger, id: ledger.open(conn) }
    }

    #[cfg(test)]
    pub(crate) fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for ConnEnd {
    fn drop(&mut self) {
        self.ledger.end(self.id);
    }
}

/// `edge_quic_lost_packets_total` and `edge_quic_congestion_events_total` per role,
/// summed from each role's ledger on every scrape.
pub(crate) struct LossCollector {
    ledgers: Vec<(Role, &'static Ledger)>,
    lost_opts: Opts,
    congestion_opts: Opts,
    descs: [IntCounterVec; 2],
}

impl LossCollector {
    pub(crate) fn new(ledgers: Vec<(Role, &'static Ledger)>) -> LossCollector {
        let lost_opts = Opts::new(
            "edge_quic_lost_packets_total",
            "Packets this side sent and declared lost, over ended and live connections.",
        );
        let congestion_opts = Opts::new(
            "edge_quic_congestion_events_total",
            "Congestion events on this side's sending path, over ended and live connections.",
        );
        let descs = [Self::vec(&lost_opts), Self::vec(&congestion_opts)];
        LossCollector { ledgers, lost_opts, congestion_opts, descs }
    }

    fn vec(opts: &Opts) -> IntCounterVec {
        IntCounterVec::new(opts.clone(), &["role"]).expect("valid quic counter")
    }
}

impl Collector for LossCollector {
    fn desc(&self) -> Vec<&Desc> {
        self.descs.iter().flat_map(|v| v.desc()).collect()
    }

    fn collect(&self) -> Vec<MetricFamily> {
        let lost = Self::vec(&self.lost_opts);
        let congestion = Self::vec(&self.congestion_opts);
        for (role, ledger) in &self.ledgers {
            let [l, c] = ledger.totals();
            lost.with_label_values(&[role.label()]).inc_by(l);
            congestion.with_label_values(&[role.label()]).inc_by(c);
        }
        let mut out = lost.collect();
        out.extend(congestion.collect());
        out
    }
}

/// The `/proc/net/snmp` `Udp:` fields exported as `netns_udp_*_total` counters: the
/// field, the series name and its help. Each counts the whole network namespace (every
/// IPv4 UDP socket in it), not only this process.
const NETNS_UDP_FIELDS: [(&str, &str, &str); 3] = [
    (
        "RcvbufErrors",
        "netns_udp_rcvbuf_errors_total",
        "UDP datagrams the kernel dropped on a full receive buffer, across the whole \
         network namespace (/proc/net/snmp Udp RcvbufErrors), not only this process.",
    ),
    (
        "InDatagrams",
        "netns_udp_in_datagrams_total",
        "UDP datagrams delivered to sockets, across the whole network namespace (every \
         IPv4 UDP socket; /proc/net/snmp Udp InDatagrams), not only this process.",
    ),
    (
        "OutDatagrams",
        "netns_udp_out_datagrams_total",
        "UDP datagrams sent, across the whole network namespace (every IPv4 UDP socket; \
         /proc/net/snmp Udp OutDatagrams), not only this process.",
    ),
];

/// One collector per [`NETNS_UDP_FIELDS`] entry, all reading the snmp file at `path`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn netns_udp_counters(path: PathBuf) -> Vec<NetnsUdpCounter> {
    NETNS_UDP_FIELDS
        .iter()
        .map(|&(field, name, help)| NetnsUdpCounter::new(path.clone(), field, name, help))
        .collect()
}

/// A `netns_udp_*_total` counter: one `Udp:` field of an snmp file, read on every
/// scrape. Absent from the scrape when the file can't be read or lacks the field.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct NetnsUdpCounter {
    path: PathBuf,
    field: &'static str,
    opts: Opts,
    desc: IntCounter,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl NetnsUdpCounter {
    pub(crate) fn new(path: PathBuf, field: &'static str, name: &str, help: &str) -> NetnsUdpCounter {
        let opts = Opts::new(name, help);
        let desc = IntCounter::with_opts(opts.clone()).expect("valid netns udp counter");
        NetnsUdpCounter { path, field, opts, desc }
    }
}

impl Collector for NetnsUdpCounter {
    fn desc(&self) -> Vec<&Desc> {
        self.desc.desc()
    }

    fn collect(&self) -> Vec<MetricFamily> {
        let Some(value) =
            std::fs::read_to_string(&self.path).ok().and_then(|s| udp_field(&s, self.field))
        else {
            return Vec::new();
        };
        let counter = IntCounter::with_opts(self.opts.clone()).expect("valid netns udp counter");
        counter.inc_by(value);
        counter.collect()
    }
}

/// The `field` column from the `Udp:` header/value line pair of `/proc/net/snmp`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn udp_field(snmp: &str, field: &str) -> Option<u64> {
    let mut udp = snmp.lines().filter(|l| l.starts_with("Udp:"));
    let header = udp.next()?;
    let values = udp.next()?;
    let col = header.split_whitespace().position(|f| f == field)?;
    values.split_whitespace().nth(col)?.parse().ok()
}

#[cfg(test)]
#[path = "quic_metrics_tests.rs"]
mod tests;
