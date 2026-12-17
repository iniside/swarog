//! The QUIC transport's Prometheus series, so a load run can tell kernel drops from late
//! drivers from real loss without a profiler. Process-global (every endpoint in the
//! process feeds one set); `app::run` registers [`collectors`] into the process's
//! private registry (this crate must not depend on `core/metrics`). Series, all but the
//! last labeled `{role}` (`client` = the client plane server, `edge` = the internal
//! edge server and client):
//! - `edge_quic_udp_recv_buffer_bytes` / `edge_quic_udp_send_buffer_bytes`: the
//!   effective UDP buffer the kernel granted the role's last bound endpoint,
//! - the per-connection series, from `quinn::Connection::stats()`. A scrape reads the
//!   role's [`Ledger`]: the totals of ended connections plus the current stats of every
//!   live one, so a connection still open at the last scrape (the internal client lives
//!   for the whole process) counts:
//!   - `edge_quic_lost_packets_total` / `edge_quic_congestion_events_total`: this side's
//!     sent packets declared lost and its congestion events,
//!   - `edge_quic_udp_datagrams_total{dir}`: UDP datagrams sent (`tx`) and received
//!     (`rx`),
//!   - `edge_quic_udp_send_ios_total`: send calls, one per transmit (one
//!     `WSASendMsg`/`sendmsg`, which may carry several datagrams). Receive calls are not
//!     visible per connection (quinn-udp receives at the endpoint),
//!   - `edge_quic_frames_total{dir,frame}`: frames sent and received per frame type, one
//!     `frame` value per [`FRAMES`] entry (every quinn `FrameStats` field),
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
    Client,
    Edge,
}

impl Role {
    const ALL: [Role; 2] = [Role::Client, Role::Edge];

    fn label(self) -> &'static str {
        match self {
            Role::Client => "client",
            Role::Edge => "edge",
        }
    }
}

struct QuicMetrics {
    recv_buffer: IntGaugeVec,
    send_buffer: IntGaugeVec,
    client_conns: Ledger,
    edge_conns: Ledger,
}

fn quic_metrics() -> &'static QuicMetrics {
    static METRICS: OnceLock<QuicMetrics> = OnceLock::new();
    METRICS.get_or_init(QuicMetrics::new)
}

impl QuicMetrics {
    fn new() -> QuicMetrics {
        let gauge =
            |name: &str, help: &str| IntGaugeVec::new(Opts::new(name, help), &["role"]).expect("valid quic gauge");
        let m = QuicMetrics {
            recv_buffer: gauge(
                "edge_quic_udp_recv_buffer_bytes",
                "Effective UDP receive buffer of the role's last bound QUIC endpoint.",
            ),
            send_buffer: gauge(
                "edge_quic_udp_send_buffer_bytes",
                "Effective UDP send buffer of the role's last bound QUIC endpoint.",
            ),
            client_conns: Ledger::new(),
            edge_conns: Ledger::new(),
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
        Box::new(ConnCollector::new(vec![
            (Role::Client, &m.client_conns),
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
    m.recv_buffer
        .with_label_values(&l)
        .set(i64::try_from(recv).unwrap_or(i64::MAX));
    m.send_buffer
        .with_label_values(&l)
        .set(i64::try_from(send).unwrap_or(i64::MAX));
}

/// The role's process-global connection ledger.
pub(crate) fn ledger(role: Role) -> &'static Ledger {
    let m = quic_metrics();
    match role {
        Role::Client => &m.client_conns,
        Role::Edge => &m.edge_conns,
    }
}

pub(crate) type FrameStat = (&'static str, fn(&quinn::FrameStats) -> u64);

/// Every quinn `FrameStats` field (quinn-proto 0.11.19) and its `frame` label: the frame's
/// name in snake case, so the `acks` field is `ack`. The ledger keeps one value per entry
/// and direction, in this order.
pub(crate) const FRAMES: [FrameStat; 24] = [
    ("ack", |f| f.acks),
    ("ack_frequency", |f| f.ack_frequency),
    ("crypto", |f| f.crypto),
    ("connection_close", |f| f.connection_close),
    ("data_blocked", |f| f.data_blocked),
    ("datagram", |f| f.datagram),
    ("handshake_done", |f| u64::from(f.handshake_done)),
    ("immediate_ack", |f| f.immediate_ack),
    ("max_data", |f| f.max_data),
    ("max_stream_data", |f| f.max_stream_data),
    ("max_streams_bidi", |f| f.max_streams_bidi),
    ("max_streams_uni", |f| f.max_streams_uni),
    ("new_connection_id", |f| f.new_connection_id),
    ("new_token", |f| f.new_token),
    ("path_challenge", |f| f.path_challenge),
    ("path_response", |f| f.path_response),
    ("ping", |f| f.ping),
    ("reset_stream", |f| f.reset_stream),
    ("retire_connection_id", |f| f.retire_connection_id),
    ("stream_data_blocked", |f| f.stream_data_blocked),
    ("streams_blocked_bidi", |f| f.streams_blocked_bidi),
    ("streams_blocked_uni", |f| f.streams_blocked_uni),
    ("stop_sending", |f| f.stop_sending),
    ("stream", |f| f.stream),
];

/// The `dir` labels: index 0 is what this side sent, 1 what it received.
const DIRS: [&str; 2] = ["tx", "rx"];

// The slots of [`Values`]: one per exported per-connection value.
const LOST: usize = 0;
const CONGESTION: usize = 1;
const SEND_IOS: usize = 2;
/// The first of the per-[`DIRS`] datagram slots.
const DATAGRAMS: usize = 3;
/// The first frame slot; see [`frame_slot`].
const FRAME_SLOTS: usize = DATAGRAMS + DIRS.len();
const SLOTS: usize = FRAME_SLOTS + DIRS.len() * FRAMES.len();

/// One connection's exported values (or a sum of them), indexed by the slot constants.
type Values = [u64; SLOTS];

/// The slot of [`FRAMES`] entry `frame` in direction `dir` (a [`DIRS`] index).
fn frame_slot(dir: usize, frame: usize) -> usize {
    FRAME_SLOTS + dir * FRAMES.len() + frame
}

/// The exported values of one connection's stats, this side's view.
fn conn_values(stats: &quinn::ConnectionStats) -> Values {
    let mut v = [0; SLOTS];
    v[LOST] = stats.path.lost_packets;
    v[CONGESTION] = stats.path.congestion_events;
    v[SEND_IOS] = stats.udp_tx.ios;
    // In [`DIRS`] order.
    let dirs = [(&stats.udp_tx, &stats.frame_tx), (&stats.udp_rx, &stats.frame_rx)];
    for (dir, (udp, frames)) in dirs.into_iter().enumerate() {
        v[DATAGRAMS + dir] = udp.datagrams;
        for (frame, (_, read)) in FRAMES.iter().enumerate() {
            v[frame_slot(dir, frame)] = read(frames);
        }
    }
    v
}

fn add(sum: &mut Values, v: &Values) {
    for (s, x) in sum.iter_mut().zip(v) {
        *s += x;
    }
}

/// One role's connections: the summed values of the ended ones and a handle to every
/// live one. One mutex covers both, so a connection's move from live to ended and a
/// scrape's sum never interleave: each connection is counted exactly once, live or ended.
pub(crate) struct Ledger {
    state: Mutex<LedgerState>,
}

struct LedgerState {
    next_id: u64,
    live: HashMap<u64, quinn::Connection>,
    ended: Values,
}

impl Ledger {
    pub(crate) fn new() -> Ledger {
        Ledger {
            state: Mutex::new(LedgerState {
                next_id: 0,
                live: HashMap::new(),
                ended: [0; SLOTS],
            }),
        }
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
            add(&mut st.ended, &conn_values(&conn.stats()));
        }
    }

    /// Ended totals plus every live connection's current values. Runs on the scrape
    /// path; `stats()` only copies counters under the connection's own lock.
    fn totals(&self) -> Values {
        let st = self.state();
        let mut sum = st.ended;
        for conn in st.live.values() {
            add(&mut sum, &conn_values(&conn.stats()));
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
        ConnEnd {
            ledger,
            id: ledger.open(conn),
        }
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

/// The per-connection families (module header), built fresh on every scrape.
struct ConnFamilies {
    lost: IntCounterVec,
    congestion: IntCounterVec,
    datagrams: IntCounterVec,
    send_ios: IntCounterVec,
    frames: IntCounterVec,
}

impl ConnFamilies {
    fn new() -> ConnFamilies {
        let vec = |name: &str, help: &str, labels: &[&str]| {
            IntCounterVec::new(Opts::new(name, help), labels).expect("valid quic counter")
        };
        ConnFamilies {
            lost: vec(
                "edge_quic_lost_packets_total",
                "Packets this side sent and declared lost, over ended and live connections.",
                &["role"],
            ),
            congestion: vec(
                "edge_quic_congestion_events_total",
                "Congestion events on this side's sending path, over ended and live connections.",
                &["role"],
            ),
            datagrams: vec(
                "edge_quic_udp_datagrams_total",
                "UDP datagrams this side sent (tx) and received (rx), over ended and live connections.",
                &["role", "dir"],
            ),
            send_ios: vec(
                "edge_quic_udp_send_ios_total",
                "UDP send calls (one per transmit, which may carry several datagrams), over ended \
                 and live connections.",
                &["role"],
            ),
            frames: vec(
                "edge_quic_frames_total",
                "QUIC frames this side sent (tx) and received (rx) per frame type, over ended and \
                 live connections.",
                &["role", "dir", "frame"],
            ),
        }
    }

    fn all(&self) -> [&IntCounterVec; 5] {
        [
            &self.lost,
            &self.congestion,
            &self.datagrams,
            &self.send_ios,
            &self.frames,
        ]
    }
}

/// The per-connection series of every role, summed from each role's ledger on every
/// scrape. Every series is set on every scrape, so each exists from the first one.
pub(crate) struct ConnCollector {
    ledgers: Vec<(Role, &'static Ledger)>,
    descs: ConnFamilies,
}

impl ConnCollector {
    pub(crate) fn new(ledgers: Vec<(Role, &'static Ledger)>) -> ConnCollector {
        ConnCollector {
            ledgers,
            descs: ConnFamilies::new(),
        }
    }
}

impl Collector for ConnCollector {
    fn desc(&self) -> Vec<&Desc> {
        self.descs.all().into_iter().flat_map(|v| v.desc()).collect()
    }

    fn collect(&self) -> Vec<MetricFamily> {
        let f = ConnFamilies::new();
        for (role, ledger) in &self.ledgers {
            let v = ledger.totals();
            let role = role.label();
            f.lost.with_label_values(&[role]).inc_by(v[LOST]);
            f.congestion.with_label_values(&[role]).inc_by(v[CONGESTION]);
            f.send_ios.with_label_values(&[role]).inc_by(v[SEND_IOS]);
            for (d, dir) in DIRS.into_iter().enumerate() {
                f.datagrams.with_label_values(&[role, dir]).inc_by(v[DATAGRAMS + d]);
                for (i, &(frame, _)) in FRAMES.iter().enumerate() {
                    f.frames
                        .with_label_values(&[role, dir, frame])
                        .inc_by(v[frame_slot(d, i)]);
                }
            }
        }
        f.all().into_iter().flat_map(|v| v.collect()).collect()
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
        NetnsUdpCounter {
            path,
            field,
            opts,
            desc,
        }
    }
}

impl Collector for NetnsUdpCounter {
    fn desc(&self) -> Vec<&Desc> {
        self.desc.desc()
    }

    fn collect(&self) -> Vec<MetricFamily> {
        let Some(value) = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| udp_field(&s, self.field))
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
