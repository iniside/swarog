//! Per (front, op) latency histograms and outcome tallies for one generator, and the
//! `gen-<HOSTNAME>.json` report that carries them to the runner, which merges the generators.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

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

pub fn record_elapsed(histogram: &mut Histogram<u64>, elapsed: Duration) {
    let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX).max(1);
    histogram.saturating_record(micros);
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
    players_stopped_by_close: Mutex<BTreeMap<String, u64>>,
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
            players_stopped_by_close: self.stopped().clone(),
        }
    }

    fn stopped(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, u64>> {
        self.players_stopped_by_close.lock().expect("loadgen: stopped-player tally poisoned")
    }
}

/// One generator's counters. The cells are built up front for every (front, op) the run can call,
/// so recording takes one lock and allocates nothing beyond a first-seen failure kind. HTTP holds no
/// connection of its own, so only QUIC and WS have [`FrontCounters`].
pub struct Stats {
    cells: HashMap<(Front, &'static str), Mutex<Cell>>,
    fronts: HashMap<Front, FrontCounters>,
    refresh_retries: HashMap<Front, AtomicU64>,
    pub players_started: AtomicU64,
    pub players_setup: AtomicU64,
}

impl Stats {
    pub fn with_cells(keys: impl IntoIterator<Item = (Front, &'static str)>) -> Stats {
        let mut cells = HashMap::new();
        let mut fronts = HashMap::new();
        let mut refresh_retries = HashMap::new();
        for key in keys {
            let cell = Cell { histogram: new_histogram(), ok: 0, failures: Vec::new() };
            cells.insert(key, Mutex::new(cell));
            if key.0 != Front::Http {
                fronts.entry(key.0).or_insert_with(FrontCounters::default);
            }
            if key.1 == REFRESH_OP {
                refresh_retries.insert(key.0, AtomicU64::new(0));
            }
        }
        Stats { cells, fronts, refresh_retries, players_started: AtomicU64::new(0), players_setup: AtomicU64::new(0) }
    }

    pub fn front(&self, front: Front) -> &FrontCounters {
        self.fronts.get(&front).unwrap_or_else(|| panic!("loadgen: no counters for front {}", front.name()))
    }

    pub fn player_stopped(&self, front: Front, close_code: &str) {
        *self.front(front).stopped().entry(close_code.to_string()).or_insert(0) += 1;
    }

    /// A refresh attempt repeated after an outcome that proves its token was not consumed.
    pub fn refresh_retried(&self, front: Front) {
        let retries = self.refresh_retries.get(&front).unwrap_or_else(|| panic!("loadgen: no refresh cell for front {}", front.name()));
        retries.fetch_add(1, Ordering::Relaxed);
    }

    pub fn players_stopped(&self) -> u64 {
        self.fronts.values().map(|counters| counters.stopped().values().sum::<u64>()).sum()
    }

    pub fn record(&self, front: Front, op: &'static str, outcome: &Outcome, elapsed: Duration) {
        let cell = self
            .cells
            .get(&(front, op))
            .unwrap_or_else(|| panic!("loadgen: no stats cell for ({}, {op})", front.name()));
        cell.lock().expect("loadgen: stats cell poisoned").record(outcome, elapsed);
    }

    /// Failed calls (ops and refreshes) plus failed connects no call recorded, so each failure counts once.
    pub fn failures(&self) -> u64 {
        let calls: u64 = self.cells.values().map(|cell| cell.lock().expect("loadgen: stats cell poisoned").failed()).sum();
        let connects: u64 = self.fronts.values().map(|counters| counters.connect_failures_outside_calls.load(Ordering::Relaxed)).sum();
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

    pub fn report(&self, host: &str, players_planned: u64) -> GenReport {
        let mut ops = Vec::new();
        let mut refresh = Vec::new();
        for ((front, op), cell) in &self.cells {
            let cell = cell.lock().expect("loadgen: stats cell poisoned");
            if cell.histogram.is_empty() {
                continue;
            }
            let calls = OpReport::new(*front, op, &cell.histogram, cell.outcomes());
            if *op == REFRESH_OP {
                let retries = self.refresh_retries.get(front).map_or(0, |retries| retries.load(Ordering::Relaxed));
                refresh.push(RefreshReport { retries, calls });
            } else {
                ops.push(calls);
            }
        }
        ops.sort_by(|a, b| (a.front, &a.op).cmp(&(b.front, &b.op)));
        refresh.sort_by_key(|report| report.calls.front);
        let mut fronts: Vec<FrontReport> = self.fronts.iter().map(|(front, counters)| counters.report(*front)).collect();
        fronts.sort_by_key(|report| report.front);
        GenReport {
            host: host.to_string(),
            players_planned,
            players_started: self.players_started.load(Ordering::Relaxed),
            players_setup: self.players_setup.load(Ordering::Relaxed),
            fronts,
            ops,
            refresh,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenReport {
    pub host: String,
    pub players_planned: u64,
    pub players_started: u64,
    pub players_setup: u64,
    pub fronts: Vec<FrontReport>,
    pub ops: Vec<OpReport>,
    pub refresh: Vec<RefreshReport>,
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
/// player's first connect, a WS rebind after a refresh); a dial inside a call is that call's
/// `connect_failed` outcome instead. `reconnects_after_close` follow a retryable WS close,
/// `redials` replace a connection that failed or dropped, `session_rebinds` reconnect a WS socket
/// with a refreshed token, and `players_stopped_by_close` counts, by close code, the players a final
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
    pub players_stopped_by_close: BTreeMap<String, u64>,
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
        histogram.add(other.decode_histogram()?).map_err(|err| format!("loadgen: merge histograms: {err:?}"))?;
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
    V2Serializer::new().serialize(histogram, &mut bytes).expect("loadgen: serialize histogram into memory");
    STANDARD.encode(bytes)
}

pub fn decode_histogram(encoded: &str) -> Result<Histogram<u64>, String> {
    let bytes = STANDARD.decode(encoded).map_err(|err| format!("loadgen: histogram is not base64: {err}"))?;
    Deserializer::new()
        .deserialize(&mut bytes.as_slice())
        .map_err(|err| format!("loadgen: histogram does not decode: {err:?}"))
}

#[cfg(test)]
#[path = "stats_tests.rs"]
mod tests;
