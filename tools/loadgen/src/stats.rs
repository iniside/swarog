//! Per (front, op) latency histograms and outcome tallies for one generator, per-front throughput
//! windows of its loop calls, and the `gen-<generator id>.json` report that carries them to the runner,
//! which merges the generators.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use hdrhistogram::serialization::{Deserializer, Serializer, V2Serializer};
use hdrhistogram::Histogram;
use serde::{Deserialize, Serialize};

use crate::fronts::{Failure, Front, Outcome};
use crate::mix::REFRESH_OP;

// Microseconds, so a sub-millisecond loopback call keeps its resolution; the 60 s bound leaves room
// above the 30 s per-call timeout, and a larger value saturates at it instead of being dropped.
pub const HIST_MAX_US: u64 = 60_000_000;
const HIST_SIGFIG: u8 = 3;

pub fn new_histogram() -> Histogram<u64> {
    Histogram::new_with_bounds(1, HIST_MAX_US, HIST_SIGFIG).expect("loadgen: valid histogram bounds")
}

/// The width of a throughput window. Windows are aligned to wall-clock time, so the same window
/// from every generator merges by its start.
pub const WINDOW_MS: u64 = 5_000;

pub fn record_elapsed(histogram: &mut Histogram<u64>, elapsed: Duration) {
    histogram.saturating_record(micros(elapsed));
}

fn micros(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX).max(1)
}

pub fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}

/// One front's loop calls that ended inside one window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WindowTally {
    calls: u64,
    failures: u64,
    latency_us_sum: u64,
}

struct Cell {
    histogram: Histogram<u64>,
    ok: u64,
    failures: Vec<(Failure, u64)>,
}

impl Cell {
    fn record(&mut self, outcome: &Outcome, elapsed: Duration) {
        record_elapsed(&mut self.histogram, elapsed);
        match outcome {
            Outcome::Ok(_) => self.ok += 1,
            Outcome::Failed(failure) => match self.failures.iter_mut().find(|(known, _)| known == failure) {
                Some((_, count)) => *count += 1,
                None => self.failures.push((failure.clone(), 1)),
            },
        }
    }

    fn outcomes(&self) -> BTreeMap<String, u64> {
        let mut outcomes = BTreeMap::new();
        if self.ok > 0 {
            outcomes.insert("ok".to_string(), self.ok);
        }
        for (failure, count) in &self.failures {
            outcomes.insert(failure.label(), *count);
        }
        outcomes
    }

    fn failed(&self) -> u64 {
        self.failures.iter().map(|(_, count)| count).sum()
    }
}

/// One front's connection counters; [`FrontReport`] says what each counts.
#[derive(Default)]
pub struct FrontCounters {
    pub connections: AtomicU64,
    pub connect_failures_outside_calls: AtomicU64,
    pub reconnects_after_close: AtomicU64,
    pub redials: AtomicU64,
    pub session_rebinds: AtomicU64,
    pub push_messages: AtomicU64,
    users_stopped_by_close: Mutex<BTreeMap<String, u64>>,
}

impl FrontCounters {
    fn report(&self, front: Front) -> FrontReport {
        let count = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        FrontReport {
            front,
            connections: count(&self.connections),
            connect_failures_outside_calls: count(&self.connect_failures_outside_calls),
            reconnects_after_close: count(&self.reconnects_after_close),
            redials: count(&self.redials),
            session_rebinds: count(&self.session_rebinds),
            push_messages: count(&self.push_messages),
            users_stopped_by_close: self.stopped().clone(),
        }
    }

    fn stopped(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, u64>> {
        self.users_stopped_by_close
            .lock()
            .expect("loadgen: stopped-user tally poisoned")
    }
}

/// One generator's counters. The cells are built up front for every (front, op) the run can call,
/// so recording takes one lock and allocates nothing beyond a first-seen failure kind. HTTP holds no
/// connection of its own, so only QUIC and WS have [`FrontCounters`].
pub struct Stats {
    cells: HashMap<(Front, &'static str), Mutex<Cell>>,
    fronts: HashMap<Front, FrontCounters>,
    refresh_retries: HashMap<Front, AtomicU64>,
    // Per front, the loop calls by the start (unix ms) of the window they ended in; refreshes and
    // the user's setup calls are kept out by the user, which alone knows which phase it is in.
    windows: HashMap<Front, Mutex<BTreeMap<u64, WindowTally>>>,
    pub users_started: AtomicU64,
    pub users_setup: AtomicU64,
}

impl Stats {
    pub fn with_cells(keys: impl IntoIterator<Item = (Front, &'static str)>) -> Stats {
        let mut cells = HashMap::new();
        let mut fronts = HashMap::new();
        let mut refresh_retries = HashMap::new();
        let mut windows = HashMap::new();
        for key in keys {
            windows.entry(key.0).or_insert_with(|| Mutex::new(BTreeMap::new()));
            let cell = Cell {
                histogram: new_histogram(),
                ok: 0,
                failures: Vec::new(),
            };
            cells.insert(key, Mutex::new(cell));
            if key.0 != Front::Http {
                fronts.entry(key.0).or_insert_with(FrontCounters::default);
            }
            if key.1 == REFRESH_OP {
                refresh_retries.insert(key.0, AtomicU64::new(0));
            }
        }
        Stats {
            cells,
            fronts,
            refresh_retries,
            windows,
            users_started: AtomicU64::new(0),
            users_setup: AtomicU64::new(0),
        }
    }

    pub fn front(&self, front: Front) -> &FrontCounters {
        self.fronts
            .get(&front)
            .unwrap_or_else(|| panic!("loadgen: no counters for front {}", front.name()))
    }

    pub fn user_stopped(&self, front: Front, close_code: &str) {
        *self.front(front).stopped().entry(close_code.to_string()).or_insert(0) += 1;
    }

    /// A refresh attempt repeated after an outcome that proves its token was not consumed.
    pub fn refresh_retried(&self, front: Front) {
        let retries = self
            .refresh_retries
            .get(&front)
            .unwrap_or_else(|| panic!("loadgen: no refresh cell for front {}", front.name()));
        retries.fetch_add(1, Ordering::Relaxed);
    }

    pub fn users_stopped(&self) -> u64 {
        self.fronts
            .values()
            .map(|counters| counters.stopped().values().sum::<u64>())
            .sum()
    }

    pub fn record(&self, front: Front, op: &'static str, outcome: &Outcome, elapsed: Duration) {
        let cell = self
            .cells
            .get(&(front, op))
            .unwrap_or_else(|| panic!("loadgen: no stats cell for ({}, {op})", front.name()));
        cell.lock()
            .expect("loadgen: stats cell poisoned")
            .record(outcome, elapsed);
    }

    /// Counts a loop call that ended at `ended_unix_ms` in its front's window. The caller decides
    /// what a loop call is: the user's own setup and its refreshes are not.
    pub fn record_window(&self, front: Front, outcome: &Outcome, elapsed: Duration, ended_unix_ms: u64) {
        let windows = self
            .windows
            .get(&front)
            .unwrap_or_else(|| panic!("loadgen: no windows for front {}", front.name()));
        let start = ended_unix_ms - ended_unix_ms % WINDOW_MS;
        let mut windows = windows.lock().expect("loadgen: window tally poisoned");
        let tally = windows.entry(start).or_default();
        tally.calls += 1;
        tally.failures += u64::from(matches!(outcome, Outcome::Failed(_)));
        tally.latency_us_sum = tally.latency_us_sum.saturating_add(micros(elapsed));
    }

    /// Failed calls (ops and refreshes) plus failed connects no call recorded, so each failure counts once.
    pub fn failures(&self) -> u64 {
        let calls: u64 = self
            .cells
            .values()
            .map(|cell| cell.lock().expect("loadgen: stats cell poisoned").failed())
            .sum();
        let connects: u64 = self
            .fronts
            .values()
            .map(|counters| counters.connect_failures_outside_calls.load(Ordering::Relaxed))
            .sum();
        calls + connects
    }

    /// Every (front, op) with a cell that recorded no call, in (front, op) order.
    pub fn uncalled(&self) -> Vec<(Front, &'static str)> {
        let mut uncalled: Vec<(Front, &'static str)> = self
            .cells
            .iter()
            .filter(|(_, cell)| cell.lock().expect("loadgen: stats cell poisoned").histogram.is_empty())
            .map(|(key, _)| *key)
            .collect();
        uncalled.sort();
        uncalled
    }

    pub fn report(&self, host: &str, users_planned: u64) -> GenReport {
        let mut ops = Vec::new();
        let mut refresh = Vec::new();
        for ((front, op), cell) in &self.cells {
            let cell = cell.lock().expect("loadgen: stats cell poisoned");
            if cell.histogram.is_empty() {
                continue;
            }
            let calls = OpReport::new(*front, op, &cell.histogram, cell.outcomes());
            if *op == REFRESH_OP {
                let retries = self
                    .refresh_retries
                    .get(front)
                    .map_or(0, |retries| retries.load(Ordering::Relaxed));
                refresh.push(RefreshReport { retries, calls });
            } else {
                ops.push(calls);
            }
        }
        ops.sort_by(|a, b| (a.front, &a.op).cmp(&(b.front, &b.op)));
        refresh.sort_by_key(|report| report.calls.front);
        let mut fronts: Vec<FrontReport> = self
            .fronts
            .iter()
            .map(|(front, counters)| counters.report(*front))
            .collect();
        fronts.sort_by_key(|report| report.front);
        let mut windows = Vec::new();
        for (front, tallies) in &self.windows {
            for (start, tally) in tallies.lock().expect("loadgen: window tally poisoned").iter() {
                windows.push(WindowReport {
                    start_unix_ms: *start,
                    front: *front,
                    calls: tally.calls,
                    failures: tally.failures,
                    latency_us_sum: tally.latency_us_sum,
                });
            }
        }
        windows.sort_by_key(|window| (window.start_unix_ms, window.front));
        GenReport {
            host: host.to_string(),
            users_planned,
            users_started: self.users_started.load(Ordering::Relaxed),
            users_setup: self.users_setup.load(Ordering::Relaxed),
            fronts,
            ops,
            refresh,
            windows,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenReport {
    pub host: String,
    pub users_planned: u64,
    pub users_started: u64,
    pub users_setup: u64,
    pub fronts: Vec<FrontReport>,
    pub ops: Vec<OpReport>,
    pub refresh: Vec<RefreshReport>,
    pub windows: Vec<WindowReport>,
}

/// One front's loop calls (no refresh, no setup cell) that ended in the [`WINDOW_MS`] window
/// starting at `start_unix_ms`: the call count, the failed calls among them and their summed
/// latency, so a mean survives merging generators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowReport {
    pub start_unix_ms: u64,
    pub front: Front,
    pub calls: u64,
    pub failures: u64,
    pub latency_us_sum: u64,
}

impl WindowReport {
    pub fn add(&mut self, other: &WindowReport) {
        self.calls += other.calls;
        self.failures += other.failures;
        self.latency_us_sum = self.latency_us_sum.saturating_add(other.latency_us_sum);
    }
}

/// One front's session refreshes, kept apart from the op cells: every attempt's outcome and latency
/// in `calls`, and `retries`, the attempts repeated after an outcome that proves the token was not
/// consumed (`rate_limited`, `connect_failed`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RefreshReport {
    pub retries: u64,
    pub calls: OpReport,
}

/// One front's connections. `connect_failures_outside_calls` are failed dials no op recorded (a
/// user's first connect, a WS rebind after a refresh); a dial inside a call is that call's
/// `connect_failed` outcome instead. `reconnects_after_close` follow a retryable WS close (a typed one, or a drop without a close frame),
/// `redials` replace a connection that failed or dropped, `session_rebinds` reconnect a WS socket
/// with a refreshed token, and `users_stopped_by_close` counts, by close code, the users a final
/// WS close ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrontReport {
    pub front: Front,
    pub connections: u64,
    pub connect_failures_outside_calls: u64,
    pub reconnects_after_close: u64,
    pub redials: u64,
    pub session_rebinds: u64,
    pub push_messages: u64,
    pub users_stopped_by_close: BTreeMap<String, u64>,
}

/// One (front, op): its call count, outcome tally, the base64 of its V2-serialized histogram,
/// and the percentiles in microseconds read from that histogram.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpReport {
    pub front: Front,
    pub op: String,
    pub count: u64,
    pub outcomes: BTreeMap<String, u64>,
    pub histogram: String,
    pub p50_us: u64,
    pub p90_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

impl OpReport {
    pub fn new(front: Front, op: &str, histogram: &Histogram<u64>, outcomes: BTreeMap<String, u64>) -> OpReport {
        OpReport {
            front,
            op: op.to_string(),
            count: histogram.len(),
            outcomes,
            histogram: encode_histogram(histogram),
            p50_us: histogram.value_at_quantile(0.50),
            p90_us: histogram.value_at_quantile(0.90),
            p95_us: histogram.value_at_quantile(0.95),
            p99_us: histogram.value_at_quantile(0.99),
            max_us: histogram.max(),
        }
    }

    pub fn decode_histogram(&self) -> Result<Histogram<u64>, String> {
        decode_histogram(&self.histogram)
    }

    /// Adds `other`, the same (front, op) from another generator, into this report.
    pub fn merge(&mut self, other: &OpReport) -> Result<(), String> {
        if (self.front, &self.op) != (other.front, &other.op) {
            return Err(format!(
                "loadgen: cannot merge ({}, {}) into ({}, {})",
                other.front.name(),
                other.op,
                self.front.name(),
                self.op
            ));
        }
        let mut histogram = self.decode_histogram()?;
        histogram
            .add(other.decode_histogram()?)
            .map_err(|err| format!("loadgen: merge histograms: {err:?}"))?;
        let mut outcomes = std::mem::take(&mut self.outcomes);
        for (label, count) in &other.outcomes {
            *outcomes.entry(label.clone()).or_insert(0) += count;
        }
        *self = OpReport::new(self.front, &self.op, &histogram, outcomes);
        Ok(())
    }
}

pub fn encode_histogram(histogram: &Histogram<u64>) -> String {
    let mut bytes = Vec::new();
    V2Serializer::new()
        .serialize(histogram, &mut bytes)
        .expect("loadgen: serialize histogram into memory");
    STANDARD.encode(bytes)
}

pub fn decode_histogram(encoded: &str) -> Result<Histogram<u64>, String> {
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|err| format!("loadgen: histogram is not base64: {err}"))?;
    Deserializer::new()
        .deserialize(&mut bytes.as_slice())
        .map_err(|err| format!("loadgen: histogram does not decode: {err:?}"))
}

#[cfg(test)]
#[path = "stats_tests.rs"]
mod tests;
