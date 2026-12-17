//! A pipelined Postgres handle: a few shared tokio-postgres clients for single autocommit
//! statements and a deadpool-postgres pool for transactions.

mod metrics;
mod stream;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deadpool_postgres::{Manager, ManagerConfig, Pool, Runtime};
use futures::future::{BoxFuture, FutureExt, Shared};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_postgres::config::{Host, SslMode};
use tokio_postgres::error::SqlState;
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::{Client, NoTls, Row, Statement};

pub use deadpool_postgres;
pub use tokio_postgres;

use stream::Counted;

/// A connection taken from the transaction pool; it goes back to the pool when dropped.
pub type TxConn = deadpool_postgres::Object;

/// A typed parameter: the value and the Postgres type it is sent as.
pub type Param<'a> = (&'a (dyn ToSql + Sync), Type);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Shared clients, picked round-robin per call.
    pub clients: usize,
    /// Size of the transaction pool.
    pub tx_connections: usize,
    /// Bounds every dial and redial of a shared client and every transaction-pool connect.
    pub connect_timeout: Duration,
    /// How long `Pipe::transaction` waits for a free pool connection.
    pub tx_wait_timeout: Duration,
    /// The `lock_timeout` session setting of the shared clients, set at connect.
    pub lock_timeout: Duration,
    /// The `statement_timeout` session setting of every shared client and transaction
    /// connection, set at connect.
    pub statement_timeout: Duration,
}

/// Raw counters of the shared clients.
#[derive(Debug, Default)]
pub struct Counters {
    pub socket_writes: AtomicU64,
    /// Statements handed to the connection and answered by the server: rows of any count
    /// (a `query_one` that finds none is counted) or a server error. A cache-miss prepare
    /// is not counted, nor a call refused before it was sent (closed handle, parameter
    /// encoding).
    pub statements: AtomicU64,
    pub dials: AtomicU64,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("pgpipe config: {0}")]
    Config(String),
    #[error(
        "pgpipe: sslmode {0:?} needs TLS, which the tokio-postgres storage trial does not \
         support; use sslmode=disable"
    )]
    Tls(SslMode),
    #[error("pgpipe: the handle is closed")]
    Closed,
    #[error("pgpipe: dial failed: {0}")]
    Dial(Arc<DialError>),
    #[error(transparent)]
    Db(tokio_postgres::Error),
    #[error("pgpipe: expected {expected}, the query returned {returned} rows")]
    RowCount { expected: &'static str, returned: usize },
    #[error("pgpipe: transaction pool: {0}")]
    Pool(deadpool_postgres::PoolError),
}

#[derive(Debug, thiserror::Error)]
pub enum DialError {
    #[error("connect timed out after {0:?}")]
    Timeout(Duration),
    #[error(transparent)]
    Io(std::io::Error),
    #[error(transparent)]
    Pg(tokio_postgres::Error),
    #[error("dial task failed: {0}")]
    Task(tokio::task::JoinError),
}

impl Error {
    /// The SQLSTATE of a statement error from either the shared clients or the pool.
    pub fn code(&self) -> Option<&SqlState> {
        match self {
            Error::Db(e) => e.code(),
            Error::Pool(deadpool_postgres::PoolError::Backend(e)) => e.code(),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Pipe {
    inner: Arc<Inner>,
}

struct Inner {
    slots: Vec<Slot>,
    next: AtomicUsize,
    closed: AtomicBool,
    dial: Arc<DialSpec>,
    counters: Arc<Counters>,
    timings: metrics::Timings,
    tx_pool: Pool,
}

struct DialSpec {
    config: tokio_postgres::Config,
    host: String,
    port: u16,
    connect_timeout: Duration,
    counters: Arc<Counters>,
}

type DialFuture = Shared<BoxFuture<'static, Result<Arc<Live>, Arc<DialError>>>>;

#[derive(Default)]
struct Slot {
    state: Mutex<SlotState>,
}

#[derive(Default)]
struct SlotState {
    live: Option<Arc<Live>>,
    dialing: Option<DialFuture>,
}

struct Live {
    client: Client,
    statements: Mutex<HashMap<String, HashMap<Vec<Type>, Statement>>>,
    task: JoinHandle<()>,
    #[cfg(test)]
    ended: tokio::sync::watch::Receiver<bool>,
}

const UNREACHABLE_DSN: &str = "postgres://pgpipe@127.0.0.1:0/pgpipe?sslmode=disable";

impl Pipe {
    /// Builds the handle without any I/O; shared clients dial on first use.
    pub fn new(dsn: &str, config: Config) -> Result<Pipe, Error> {
        if config.clients == 0 || config.tx_connections == 0 {
            return Err(Error::Config(
                "clients and tx_connections must be at least 1".to_string(),
            ));
        }
        if config.lock_timeout < Duration::from_millis(1) {
            return Err(Error::Config("lock_timeout must be at least 1 ms".to_string()));
        }
        if config.statement_timeout < Duration::from_millis(1) {
            return Err(Error::Config("statement_timeout must be at least 1 ms".to_string()));
        }
        let mut pg: tokio_postgres::Config = dsn.parse().map_err(|e: tokio_postgres::Error| {
            Error::Config(match std::error::Error::source(&e) {
                Some(cause) => format!("DSN: {e}: {cause}"),
                None => format!("DSN: {e}"),
            })
        })?;
        match pg.get_ssl_mode() {
            SslMode::Disable => {}
            mode => return Err(Error::Tls(mode)),
        }
        let host = match pg.get_hosts() {
            [Host::Tcp(host)] if pg.get_hostaddrs().is_empty() => host.clone(),
            _ => return Err(Error::Config("the DSN must name exactly one TCP host".to_string())),
        };
        let port = match pg.get_ports() {
            [] => 5432,
            [port] => *port,
            _ => return Err(Error::Config("the DSN must name at most one port".to_string())),
        };
        let statement_timeout = format!("-c statement_timeout={}", config.statement_timeout.as_millis());
        let options = match pg.get_options() {
            Some(options) => format!("{options} {statement_timeout}"),
            None => statement_timeout,
        };
        pg.options(&options);
        let mut shared = pg.clone();
        shared.options(format!("{options} -c lock_timeout={}", config.lock_timeout.as_millis()));
        let manager = Manager::from_config(pg, NoTls, ManagerConfig::default());
        let tx_pool = Pool::builder(manager)
            .max_size(config.tx_connections)
            .wait_timeout(Some(config.tx_wait_timeout))
            .create_timeout(Some(config.connect_timeout))
            .runtime(Runtime::Tokio1)
            .build()
            .map_err(|e| Error::Config(format!("transaction pool: {e}")))?;
        let counters = Arc::new(Counters::default());
        Ok(Pipe {
            inner: Arc::new(Inner {
                slots: (0..config.clients).map(|_| Slot::default()).collect(),
                next: AtomicUsize::new(0),
                closed: AtomicBool::new(false),
                dial: Arc::new(DialSpec {
                    config: shared,
                    host,
                    port,
                    connect_timeout: config.connect_timeout,
                    counters: counters.clone(),
                }),
                counters,
                timings: metrics::Timings::new(),
                tx_pool,
            }),
        })
    }

    /// A handle whose every dial fails, for processes that build modules but never query.
    pub fn unreachable() -> Pipe {
        let config = Config {
            clients: 1,
            tx_connections: 1,
            connect_timeout: Duration::from_secs(1),
            tx_wait_timeout: Duration::from_secs(1),
            lock_timeout: Duration::from_secs(1),
            statement_timeout: Duration::from_secs(1),
        };
        Pipe::new(UNREACHABLE_DSN, config).expect("the unreachable DSN parses")
    }

    pub fn counters(&self) -> &Counters {
        &self.inner.counters
    }

    /// Prometheus views of [`Pipe::counters`], read on every scrape, and the transaction
    /// timing histograms.
    pub fn collectors(&self) -> Vec<Box<dyn prometheus::core::Collector>> {
        metrics::collectors(&self.inner.counters, &self.inner.timings)
    }

    /// Records the client-side time of one phase of a caller's transaction, served as
    /// `pgpipe_tx_phase_seconds{op, phase}`.
    pub fn observe_phase(&self, op: &str, phase: &str, took: Duration) {
        self.inner.timings.observe_phase(op, phase, took);
    }

    /// Parameters carry their type, so a value the SQL casts (`$1::uuid`) can be sent as
    /// `TEXT` and the cast and its errors stay on the server.
    pub async fn query(&self, sql: &str, params: &[Param<'_>]) -> Result<Vec<Row>, Error> {
        let (live, statement) = self.prepared(sql, params).await?;
        self.answered(live.client.query(&statement, &values(params)).await)
    }

    pub async fn query_opt(&self, sql: &str, params: &[Param<'_>]) -> Result<Option<Row>, Error> {
        let mut rows = self.query(sql, params).await?;
        if rows.len() > 1 {
            return Err(Error::RowCount {
                expected: "at most one row",
                returned: rows.len(),
            });
        }
        Ok(rows.pop())
    }

    pub async fn query_one(&self, sql: &str, params: &[Param<'_>]) -> Result<Row, Error> {
        let rows = self.query(sql, params).await?;
        let returned = rows.len();
        match <[Row; 1]>::try_from(rows) {
            Ok([row]) => Ok(row),
            Err(_) => Err(Error::RowCount {
                expected: "one row",
                returned,
            }),
        }
    }

    pub async fn execute(&self, sql: &str, params: &[Param<'_>]) -> Result<u64, Error> {
        let (live, statement) = self.prepared(sql, params).await?;
        self.answered(live.client.execute(&statement, &values(params)).await)
    }

    /// A connection of its own for a transaction, waiting at most `tx_wait_timeout`.
    pub async fn transaction(&self) -> Result<TxConn, Error> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        let started = Instant::now();
        let conn = self.inner.tx_pool.get().await;
        self.inner.timings.observe_acquire(started.elapsed());
        conn.map_err(Error::Pool)
    }

    /// Stops every shared client's connection task and closes the transaction pool.
    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
        for slot in &self.inner.slots {
            let mut state = slot.state.lock().unwrap();
            state.dialing = None;
            if let Some(live) = state.live.take() {
                live.task.abort();
            }
        }
        self.inner.tx_pool.close();
    }

    async fn prepared(&self, sql: &str, params: &[Param<'_>]) -> Result<(Arc<Live>, Statement), Error> {
        let live = self.client().await?;
        let types: Vec<Type> = params.iter().map(|(_, ty)| ty.clone()).collect();
        let cached = live
            .statements
            .lock()
            .unwrap()
            .get(sql)
            .and_then(|by_types| by_types.get(&types))
            .cloned();
        let statement = match cached {
            Some(statement) => statement,
            None => {
                let statement = live.client.prepare_typed(sql, &types).await.map_err(Error::Db)?;
                live.statements
                    .lock()
                    .unwrap()
                    .entry(sql.to_string())
                    .or_default()
                    .insert(types, statement.clone());
                statement
            }
        };
        Ok((live, statement))
    }

    fn answered<T>(&self, outcome: Result<T, tokio_postgres::Error>) -> Result<T, Error> {
        if outcome.as_ref().map_or_else(|e| e.as_db_error().is_some(), |_| true) {
            self.inner.counters.statements.fetch_add(1, Ordering::Relaxed);
        }
        outcome.map_err(Error::Db)
    }

    async fn client(&self) -> Result<Arc<Live>, Error> {
        let index = self.inner.next.fetch_add(1, Ordering::Relaxed) % self.inner.slots.len();
        let slot = &self.inner.slots[index];
        let dial = {
            let mut state = slot.state.lock().unwrap();
            if self.inner.closed.load(Ordering::Acquire) {
                return Err(Error::Closed);
            }
            if let Some(live) = &state.live {
                if !live.client.is_closed() {
                    return Ok(live.clone());
                }
            }
            match &state.dialing {
                Some(dial) => dial.clone(),
                None => {
                    let guard = DialGuard {
                        inner: self.inner.clone(),
                        index,
                        settled: false,
                    };
                    let task = tokio::spawn(async move {
                        let outcome = dial(guard.inner.dial.clone()).await;
                        guard.settle(&outcome);
                        outcome
                    });
                    let dial = async move { task.await.unwrap_or_else(|e| Err(Arc::new(DialError::Task(e)))) }
                        .boxed()
                        .shared();
                    state.dialing = Some(dial.clone());
                    dial
                }
            }
        };
        let outcome = dial.await;
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        outcome.map_err(Error::Dial)
    }

    #[cfg(test)]
    async fn wait_ended(&self, index: usize) {
        let live = self.inner.slots[index].state.lock().unwrap().live.clone();
        if let Some(live) = live {
            let mut ended = live.ended.clone();
            let _ = ended.wait_for(|ended| *ended).await;
        }
    }
}

impl Inner {
    fn settle(&self, index: usize, outcome: &Result<Arc<Live>, Arc<DialError>>) {
        let mut state = self.slots[index].state.lock().unwrap();
        state.dialing = None;
        if let Ok(live) = outcome {
            if self.closed.load(Ordering::Acquire) {
                live.task.abort();
            } else if let Some(old) = state.live.replace(live.clone()) {
                old.task.abort();
            }
        }
    }
}

/// Clears its slot's `dialing` entry when the dial task ends without settling (cancelled
/// with its runtime, or panicked), so the next call dials afresh instead of rejoining a
/// dial that resolved to `DialError::Task`.
struct DialGuard {
    inner: Arc<Inner>,
    index: usize,
    settled: bool,
}

impl DialGuard {
    fn settle(mut self, outcome: &Result<Arc<Live>, Arc<DialError>>) {
        self.inner.settle(self.index, outcome);
        self.settled = true;
    }
}

impl Drop for DialGuard {
    fn drop(&mut self) {
        if !self.settled {
            let mut state = self.inner.slots[self.index]
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.dialing = None;
        }
    }
}

fn values<'a>(params: &'a [Param<'a>]) -> Vec<&'a (dyn ToSql + Sync)> {
    params.iter().map(|(value, _)| *value).collect()
}

async fn dial(spec: Arc<DialSpec>) -> Result<Arc<Live>, Arc<DialError>> {
    spec.counters.dials.fetch_add(1, Ordering::Relaxed);
    let connect = async {
        let stream = socket(&spec).await?;
        let stream = Counted {
            stream,
            counters: spec.counters.clone(),
        };
        spec.config.connect_raw(stream, NoTls).await.map_err(DialError::Pg)
    };
    let (client, connection) = tokio::time::timeout(spec.connect_timeout, connect)
        .await
        .map_err(|_| Arc::new(DialError::Timeout(spec.connect_timeout)))?
        .map_err(Arc::new)?;
    #[cfg(test)]
    let (ended_tx, ended) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        let _ = connection.await;
        #[cfg(test)]
        let _ = ended_tx.send(true);
    });
    Ok(Arc::new(Live {
        client,
        statements: Mutex::new(HashMap::new()),
        task,
        #[cfg(test)]
        ended,
    }))
}

async fn socket(spec: &DialSpec) -> Result<TcpStream, DialError> {
    let stream = TcpStream::connect((spec.host.as_str(), spec.port))
        .await
        .map_err(DialError::Io)?;
    stream.set_nodelay(true).map_err(DialError::Io)?;
    let options = SockRef::from(&stream);
    #[cfg(target_os = "linux")]
    if let Some(timeout) = spec.config.get_tcp_user_timeout() {
        options.set_tcp_user_timeout(Some(*timeout)).map_err(DialError::Io)?;
    }
    if spec.config.get_keepalives() {
        let mut keepalive = TcpKeepalive::new().with_time(spec.config.get_keepalives_idle());
        #[cfg(not(any(target_os = "aix", target_os = "redox", target_os = "solaris", target_os = "openbsd")))]
        if let Some(interval) = spec.config.get_keepalives_interval() {
            keepalive = keepalive.with_interval(interval);
        }
        #[cfg(not(any(
            target_os = "aix",
            target_os = "redox",
            target_os = "solaris",
            target_os = "windows",
            target_os = "openbsd"
        )))]
        if let Some(retries) = spec.config.get_keepalives_retries() {
            keepalive = keepalive.with_retries(retries);
        }
        options.set_tcp_keepalive(&keepalive).map_err(DialError::Io)?;
    }
    Ok(stream)
}

#[cfg(test)]
mod tests;
