use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use prometheus::core::{Collector, Desc};
use prometheus::proto::MetricFamily;
use prometheus::{Histogram, HistogramOpts, HistogramVec, IntCounter, Opts};

use crate::Counters;

type Source = fn(&Counters) -> &AtomicU64;

const SERIES: [(&str, &str, Source); 3] = [
    (
        "pgpipe_socket_writes_total",
        "Socket writes made by the shared Postgres clients.",
        |c| &c.socket_writes,
    ),
    (
        "pgpipe_statements_total",
        "Statements handed to the shared Postgres clients and answered by the server.",
        |c| &c.statements,
    ),
    (
        "pgpipe_dials_total",
        "Dials of a shared Postgres client, first connects and redials.",
        |c| &c.dials,
    ),
];

/// Seconds, from 0.5 ms to 60 s: a request that stalls up to a client's 30 s timeout lands
/// in a bucket of its own instead of the top one.
const BUCKETS: [f64; 18] = [
    0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 20.0, 30.0, 45.0, 60.0,
];

/// Where a transaction's time goes, client side: the wait for a pooled connection, and the
/// phases a caller times around its own awaits.
pub(crate) struct Timings {
    acquire: Histogram,
    phase: HistogramVec,
}

impl Timings {
    pub(crate) fn new() -> Timings {
        let acquire = Histogram::with_opts(
            HistogramOpts::new(
                "pgpipe_tx_acquire_seconds",
                "Wait for a transaction-pool connection, observed on success and on error.",
            )
            .buckets(BUCKETS.to_vec()),
        )
        .expect("valid pgpipe histogram");
        let phase = HistogramVec::new(
            HistogramOpts::new(
                "pgpipe_tx_phase_seconds",
                "Client-side time of one phase of a caller's transaction.",
            )
            .buckets(BUCKETS.to_vec()),
            &["op", "phase"],
        )
        .expect("valid pgpipe histogram");
        Timings { acquire, phase }
    }

    pub(crate) fn observe_acquire(&self, took: Duration) {
        self.acquire.observe(took.as_secs_f64());
    }

    pub(crate) fn observe_phase(&self, op: &str, phase: &str, took: Duration) {
        self.phase.with_label_values(&[op, phase]).observe(took.as_secs_f64());
    }
}

pub(crate) fn collectors(counters: &Arc<Counters>, timings: &Timings) -> Vec<Box<dyn Collector>> {
    let mut collectors: Vec<Box<dyn Collector>> = SERIES
        .iter()
        .map(|&(name, help, source)| {
            let opts = Opts::new(name, help);
            let desc = IntCounter::with_opts(opts.clone()).expect("valid pgpipe counter");
            Box::new(CounterView {
                counters: counters.clone(),
                source,
                opts,
                desc,
            }) as Box<dyn Collector>
        })
        .collect();
    collectors.push(Box::new(timings.acquire.clone()));
    collectors.push(Box::new(timings.phase.clone()));
    collectors
}

struct CounterView {
    counters: Arc<Counters>,
    source: Source,
    opts: Opts,
    desc: IntCounter,
}

impl Collector for CounterView {
    fn desc(&self) -> Vec<&Desc> {
        self.desc.desc()
    }

    fn collect(&self) -> Vec<MetricFamily> {
        let counter = IntCounter::with_opts(self.opts.clone()).expect("valid pgpipe counter");
        counter.inc_by((self.source)(&self.counters).load(Ordering::Relaxed));
        counter.collect()
    }
}
