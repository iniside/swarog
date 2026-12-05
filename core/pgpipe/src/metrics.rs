use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use prometheus::core::{Collector, Desc};
use prometheus::proto::MetricFamily;
use prometheus::{IntCounter, Opts};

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

pub(crate) fn collectors(counters: &Arc<Counters>) -> Vec<Box<dyn Collector>> {
    SERIES
        .iter()
        .map(|&(name, help, source)| {
            let opts = Opts::new(name, help);
            let desc = IntCounter::with_opts(opts.clone()).expect("valid pgpipe counter");
            Box::new(CounterView { counters: counters.clone(), source, opts, desc })
                as Box<dyn Collector>
        })
        .collect()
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
