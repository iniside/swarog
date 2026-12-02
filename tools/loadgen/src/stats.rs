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

/// One generator's counters. The cells are built up front for every (front, op) the run can call,
/// so recording takes one lock and allocates nothing beyond a first-seen failure kind.
pub struct Stats {
    cells: HashMap<(Front, &'static str), Mutex<Cell>>,
    pub connections: AtomicU64,
    pub connect_failures: AtomicU64,
    pub reconnects: AtomicU64,
    pub push_messages: AtomicU64,
    pub players_started: AtomicU64,
    pub players_setup: AtomicU64,
}

impl Stats {
    pub fn new(fronts: &[Front], ops: &[&'static str]) -> Stats {
        Stats::with_cells(fronts.iter().flat_map(|front| ops.iter().map(move |op| (*front, *op))))
    }

    pub fn with_cells(keys: impl IntoIterator<Item = (Front, &'static str)>) -> Stats {
        let mut cells = HashMap::new();
        for key in keys {
            let cell = Cell { histogram: new_histogram(), ok: 0, failures: Vec::new() };
            cells.insert(key, Mutex::new(cell));
        }
        Stats {
            cells,
            connections: AtomicU64::new(0),
            connect_failures: AtomicU64::new(0),
            reconnects: AtomicU64::new(0),
            push_messages: AtomicU64::new(0),
            players_started: AtomicU64::new(0),
            players_setup: AtomicU64::new(0),
        }
    }

    pub fn record(&self, front: Front, op: &'static str, outcome: &Outcome, elapsed: Duration) {
        let cell = self
            .cells
            .get(&(front, op))
            .unwrap_or_else(|| panic!("loadgen: no stats cell for ({}, {op})", front.name()));
        cell.lock().expect("loadgen: stats cell poisoned").record(outcome, elapsed);
    }

    pub fn failures(&self) -> u64 {
        let calls: u64 = self.cells.values().map(|cell| cell.lock().expect("loadgen: stats cell poisoned").failed()).sum();
        calls + self.connect_failures.load(Ordering::Relaxed)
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
        for ((front, op), cell) in &self.cells {
            let cell = cell.lock().expect("loadgen: stats cell poisoned");
            if cell.histogram.is_empty() {
                continue;
            }
            ops.push(OpReport::new(*front, op, &cell.histogram, cell.outcomes()));
        }
        ops.sort_by(|a, b| (a.front, &a.op).cmp(&(b.front, &b.op)));
        GenReport {
            host: host.to_string(),
            players_planned,
            players_started: self.players_started.load(Ordering::Relaxed),
            players_setup: self.players_setup.load(Ordering::Relaxed),
            connections: self.connections.load(Ordering::Relaxed),
            connect_failures: self.connect_failures.load(Ordering::Relaxed),
            reconnects: self.reconnects.load(Ordering::Relaxed),
            push_messages: self.push_messages.load(Ordering::Relaxed),
            ops,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenReport {
    pub host: String,
    pub players_planned: u64,
    pub players_started: u64,
    pub players_setup: u64,
    pub connections: u64,
    pub connect_failures: u64,
    pub reconnects: u64,
    pub push_messages: u64,
    pub ops: Vec<OpReport>,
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
