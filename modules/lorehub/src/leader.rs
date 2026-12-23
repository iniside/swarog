//! The event bridge's leader and its supervision. One process at a time leads: the one holding the
//! session advisory lock (`LOCK_CLASS`, `LOCK_ID`) on a connection of its own, outside the pool. The
//! leader probes that connection every [`PROBE_PERIOD`] and goes back to candidacy when a probe
//! fails; a follower tries for the lock every [`CANDIDACY_PERIOD`]. Correctness never rests on the
//! lock: it only spares the replicas doing the same work.
//!
//! While leading, the session runs and restarts after each failure with the catalog's backoff (1 s
//! doubling to 30 s; a session that ran at least 30 s restarts after 1 s). A panic or an exit of the
//! loop while lorehub runs marks the bridge dead. `stop` signals the loop, waits [`STOP_GRACE`], then
//! aborts it.
//!
//! The `/readyz` check [`READY_CHECK`], contributed only with a bridge, is red when the loop died,
//! or when this process leads and its last complete sweep, or its first taking the lead, is more
//! than [`STALL_SWEEPS`] sweep periods old. A process that does not lead is green. A lead lost to a
//! failed probe, or a lock out of reach, keeps that clock running until another process is seen
//! holding the lock, so a flapping leader that never sweeps turns red on its next lead.

use std::convert::Infallible;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use bus::Bus;
use futures::FutureExt;
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::bridge::Bridge;
use crate::catalog::{FIRST_BACKOFF, MAX_BACKOFF};
use crate::client::LoreClient;
use crate::streams::{StreamBoard, Streams};

/// The lock's class in the two-int form: "lore" in ASCII.
pub(crate) const LOCK_CLASS: i32 = 0x6c6f_7265;
pub(crate) const LOCK_ID: i32 = 1;
pub(crate) const PROBE_PERIOD: Duration = Duration::from_secs(5);
pub(crate) const CANDIDACY_PERIOD: Duration = Duration::from_secs(5);
/// Bounds the dial with the lock query, a probe, and the close of a follower's connection.
pub(crate) const DB_DEADLINE: Duration = Duration::from_secs(5);
/// Bounds the release: the unlock and the close together.
pub(crate) const RELEASE_DEADLINE: Duration = Duration::from_secs(3);
/// Over [`RELEASE_DEADLINE`], so a stop that releases the lock never aborts, and under the app's
/// default 5 s module stop grace.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(4);
const _: () = assert!(STOP_GRACE.as_millis() > RELEASE_DEADLINE.as_millis());
/// The lock connection's `idle_session_timeout`; the probes every [`PROBE_PERIOD`] keep a live
/// leader's session far from it.
pub(crate) const IDLE_SESSION_TIMEOUT: &str = "30s";
pub(crate) const READY_CHECK: &str = "lorehub-bridge";
pub(crate) const STALL_SWEEPS: u32 = 3;

/// Tries for the leader lock.
#[async_trait]
pub(crate) trait Candidacy: Send + Sync {
    /// The lock when this process took it, `None` when another process holds it.
    async fn try_lead(&self) -> anyhow::Result<Option<Box<dyn Lead>>>;
}

/// The held leader lock.
#[async_trait]
pub(crate) trait Lead: Send {
    /// Fails once the lock's connection is gone.
    async fn probe(&mut self) -> anyhow::Result<()>;

    async fn release(self: Box<Self>);
}

/// What runs while this process leads.
#[async_trait]
pub(crate) trait Session: Send + Sync {
    /// Runs until it fails, and answers why.
    async fn run(&self, health: &Health) -> anyhow::Error;
}

/// The leader lock on Postgres, one dedicated connection per attempt.
pub(crate) struct PgCandidacy {
    pool: PgPool,
    key: (i32, i32),
}

impl PgCandidacy {
    pub(crate) fn new(pool: PgPool) -> PgCandidacy {
        PgCandidacy::with_key(pool, (LOCK_CLASS, LOCK_ID))
    }

    pub(crate) fn with_key(pool: PgPool, key: (i32, i32)) -> PgCandidacy {
        PgCandidacy { pool, key }
    }

    /// The lock's own connection, outside the pool. A leader cut off from Postgres stops probing,
    /// but its server backend would keep the lock until the OS's TCP keepalive gives up (about
    /// 2 h), with no replica leading and every one green; `idle_session_timeout` (PostgreSQL 14+)
    /// makes the server end that session, and free the lock, [`IDLE_SESSION_TIMEOUT`] after its
    /// last query.
    pub(crate) async fn connect(&self) -> sqlx::Result<PgConnection> {
        let options = (*self.pool.connect_options())
            .clone()
            .options([("idle_session_timeout", IDLE_SESSION_TIMEOUT)]);
        PgConnection::connect_with(&options).await
    }
}

#[async_trait]
impl Candidacy for PgCandidacy {
    async fn try_lead(&self) -> anyhow::Result<Option<Box<dyn Lead>>> {
        let (conn, locked) = within("taking the leader lock", async {
            let mut conn = self.connect().await?;
            let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, $2)")
                .bind(self.key.0)
                .bind(self.key.1)
                .fetch_one(&mut conn)
                .await?;
            Ok((conn, locked))
        })
        .await?;
        if !locked {
            close(conn).await;
            return Ok(None);
        }
        Ok(Some(Box::new(PgLead { conn, key: self.key })))
    }
}

struct PgLead {
    conn: PgConnection,
    key: (i32, i32),
}

#[async_trait]
impl Lead for PgLead {
    async fn probe(&mut self) -> anyhow::Result<()> {
        let conn = &mut self.conn;
        within("probing the leader connection", async {
            sqlx::query("SELECT 1").execute(conn).await?;
            Ok(())
        })
        .await
    }

    /// Unlocks, then closes, so the next candidate finds the lock free at once; a failed or late
    /// release drops the connection, which frees the lock once the server sees it gone.
    async fn release(self: Box<Self>) {
        let PgLead { mut conn, key } = *self;
        let released = tokio::time::timeout(RELEASE_DEADLINE, async move {
            let unlocked: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1, $2)")
                .bind(key.0)
                .bind(key.1)
                .fetch_one(&mut conn)
                .await?;
            conn.close().await?;
            anyhow::Ok(unlocked)
        })
        .await;
        match released {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => tracing::warn!("lorehub bridge: the leader lock was not held at its release"),
            Ok(Err(e)) => tracing::warn!(error = %e, "lorehub bridge: releasing the leader lock failed"),
            Err(_) => tracing::warn!("lorehub bridge: releasing the leader lock timed out"),
        }
    }
}

async fn close(conn: PgConnection) {
    match tokio::time::timeout(DB_DEADLINE, conn.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!(error = %e, "lorehub bridge: closing the leader connection failed"),
        Err(_) => tracing::warn!("lorehub bridge: closing the leader connection timed out"),
    }
}

async fn within<T>(what: &str, work: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::time::timeout(DB_DEADLINE, work)
        .await
        .map_err(|_| anyhow::anyhow!("lorehub bridge: {what} took over {}s", DB_DEADLINE.as_secs()))?
}

/// The configured bridge's session: the repositories' streams and the sweep, over the state's pool
/// and bus.
pub(crate) struct BridgeSession {
    pub(crate) bridge: Arc<Bridge>,
    pub(crate) pool: PgPool,
    pub(crate) bus: Arc<Bus>,
}

#[async_trait]
impl Session for BridgeSession {
    /// Takes the service token, which a refused setup fails at once, then follows the streams and
    /// sweeps over a client and channel of this run's own; ending the run closes them.
    async fn run(&self, health: &Health) -> anyhow::Error {
        if let Err(e) = self.bridge.tokens.bearer().await {
            return e;
        }
        let lore = match LoreClient::new(&self.bridge.config, self.bridge.tokens.clone()) {
            Ok(lore) => lore,
            Err(e) => return e,
        };
        crate::lore_link::check_if_logged(&self.bridge, &self.pool);
        let mut streams = Streams::new(self.pool.clone(), self.bus.clone(), lore, health.streams().clone());
        match streams.run(self.bridge.config.sweep, health).await {}
    }
}

/// The bridge's `/readyz` verdict, and the lead and streams the admin page shows.
pub(crate) struct Health {
    sweep: Duration,
    dead: AtomicBool,
    stopping: AtomicBool,
    lead: Mutex<LeadState>,
    streams: Arc<StreamBoard>,
}

#[derive(Default)]
struct LeadState {
    /// This process holds the lock.
    leading: bool,
    /// When the last complete sweep ended, or the lead was first taken; kept across a lost lead
    /// until another process is seen holding the lock or this one stops.
    stall_since: Option<Instant>,
}

impl Health {
    pub(crate) fn new(sweep: Duration) -> Health {
        Health {
            sweep,
            dead: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            lead: Mutex::default(),
            streams: Arc::default(),
        }
    }

    /// This process holds the lock.
    pub(crate) fn leading(&self) -> bool {
        self.state().leading
    }

    /// The streams of this process's current lead run.
    pub(crate) fn streams(&self) -> &Arc<StreamBoard> {
        &self.streams
    }

    fn state(&self) -> MutexGuard<'_, LeadState> {
        self.lead.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Seeds the stall clock only on a lead taken first or after following; a re-lead after a lost
    /// probe or a lock out of reach keeps it.
    pub(crate) fn lead(&self) {
        let mut state = self.state();
        state.leading = true;
        state.stall_since.get_or_insert_with(Instant::now);
    }

    /// The lead was lost to a failed probe, or the lock is out of reach: no other process is known
    /// to lead, so the stall clock keeps running.
    pub(crate) fn unlead(&self) {
        self.state().leading = false;
    }

    /// Another process holds the lock, or this one stopped.
    pub(crate) fn follow(&self) {
        *self.state() = LeadState::default();
    }

    /// Records a complete sweep; only a process that leads records one, so a sweep that ends after
    /// the lead was lost never hides the stall of the next lead.
    pub(crate) fn swept(&self) {
        let mut state = self.state();
        if state.leading {
            state.stall_since = Some(Instant::now());
        }
    }

    /// When the stall clock started: the last complete sweep, or the first lead.
    #[cfg(test)]
    pub(crate) fn stall_since(&self) -> Option<Instant> {
        self.state().stall_since
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        if self.dead.load(Ordering::SeqCst) {
            return Err("lorehub bridge task died".into());
        }
        let since = {
            let state = self.state();
            match state.stall_since {
                Some(since) if state.leading => since,
                _ => return Ok(()),
            }
        };
        let max = self.sweep * STALL_SWEEPS;
        let age = since.elapsed();
        if age > max && !self.stopping.load(Ordering::SeqCst) {
            return Err(format!(
                "lorehub bridge leads with no complete sweep in {}s (over {}s)",
                age.as_secs(),
                max.as_secs()
            ));
        }
        Ok(())
    }
}

pub(crate) fn readiness_check(health: Arc<Health>) -> httpmw::ReadyCheck {
    httpmw::ReadyCheck::new(READY_CHECK, move || {
        let health = health.clone();
        async move { health.check() }
    })
}

/// Tries for the lead until `stop` turns true, running `session` while it leads.
pub(crate) async fn supervise(
    candidacy: &dyn Candidacy,
    session: &dyn Session,
    health: &Health,
    mut stop: watch::Receiver<bool>,
) {
    let mut retry = FIRST_BACKOFF;
    loop {
        let tried = tokio::select! {
            biased;
            () = stopped(&mut stop) => return,
            tried = candidacy.try_lead() => tried,
        };
        let mut lead = match tried {
            Ok(Some(lead)) => {
                retry = FIRST_BACKOFF;
                lead
            }
            Ok(None) => {
                retry = FIRST_BACKOFF;
                health.follow();
                if pause(&mut stop, CANDIDACY_PERIOD).await {
                    return;
                }
                continue;
            }
            Err(e) => {
                // Keeps the stall clock: a lock out of reach is no sign that another process leads.
                health.unlead();
                tracing::warn!(error = %format!("{e:#}"), retry_in = ?retry, "lorehub bridge: taking the leader lock failed");
                if pause(&mut stop, retry).await {
                    return;
                }
                retry = (retry * 2).min(MAX_BACKOFF);
                continue;
            }
        };
        health.lead();
        tracing::info!("lorehub bridge: this process leads");
        let lost = tokio::select! {
            biased;
            () = stopped(&mut stop) => None,
            e = lost(&mut *lead) => Some(e),
            never = restarting(session, health) => match never {},
        };
        match lost {
            None => {
                health.follow();
                lead.release().await;
                return;
            }
            Some(e) => {
                health.unlead();
                tracing::warn!(error = %format!("{e:#}"), "lorehub bridge: lost the leader connection, back to candidacy");
            }
        }
    }
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopping| *stopping).await;
}

/// Sleeps `period`; true when `stop` turned true first.
async fn pause(stop: &mut watch::Receiver<bool>, period: Duration) -> bool {
    tokio::select! {
        biased;
        () = stopped(stop) => true,
        () = tokio::time::sleep(period) => false,
    }
}

async fn lost(lead: &mut dyn Lead) -> anyhow::Error {
    loop {
        tokio::time::sleep(PROBE_PERIOD).await;
        if let Err(e) = lead.probe().await {
            return e;
        }
    }
}

async fn restarting(session: &dyn Session, health: &Health) -> Infallible {
    let mut backoff = FIRST_BACKOFF;
    loop {
        let started = Instant::now();
        let e = session.run(health).await;
        if started.elapsed() >= MAX_BACKOFF {
            backoff = FIRST_BACKOFF;
        }
        tracing::warn!(error = %format!("{e:#}"), retry_in = ?backoff, "lorehub bridge: the bridge failed, restarting it");
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// The bridge's candidacy, session and health, and its loop once started.
pub(crate) struct Supervisor<C, S> {
    pub(crate) candidacy: Arc<C>,
    pub(crate) session: Arc<S>,
    pub(crate) health: Arc<Health>,
    running: Mutex<Option<Running>>,
}

struct Running {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl<C: Candidacy + 'static, S: Session + 'static> Supervisor<C, S> {
    pub(crate) fn new(candidacy: C, session: S, sweep: Duration) -> Supervisor<C, S> {
        Supervisor {
            candidacy: Arc::new(candidacy),
            session: Arc::new(session),
            health: Arc::new(Health::new(sweep)),
            running: Mutex::new(None),
        }
    }

    /// Spawns the loop under a wrapper that marks the bridge dead when the loop panics or exits
    /// while lorehub runs.
    pub(crate) fn start(&self) {
        let (stop, stopping) = watch::channel(false);
        let (candidacy, session, health) = (self.candidacy.clone(), self.session.clone(), self.health.clone());
        let task = tokio::spawn(async move {
            let ended = AssertUnwindSafe(supervise(&*candidacy, &*session, &health, stopping))
                .catch_unwind()
                .await;
            if !health.stopping.load(Ordering::SeqCst) {
                match ended {
                    Ok(()) => tracing::error!("lorehub bridge: the bridge loop exited while lorehub runs"),
                    Err(_) => tracing::error!("lorehub bridge: the bridge loop panicked"),
                }
                health.dead.store(true, Ordering::SeqCst);
            }
        });
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = Some(Running { stop, task });
    }

    /// Signals the loop, waits [`STOP_GRACE`] for it, then aborts it. True when it ended within the
    /// grace, or never ran.
    pub(crate) async fn stop(&self) -> bool {
        self.health.stopping.store(true, Ordering::SeqCst);
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(Running { stop, mut task }) = running else {
            return true;
        };
        let _ = stop.send(true);
        match tokio::time::timeout(STOP_GRACE, &mut task).await {
            Ok(Ok(())) => true,
            Ok(Err(e)) => {
                tracing::error!(error = %e, "lorehub bridge: the bridge task ended abnormally");
                false
            }
            Err(_) => {
                tracing::error!(
                    grace_secs = STOP_GRACE.as_secs(),
                    "lorehub bridge: the bridge loop outlived the stop grace; aborting it"
                );
                task.abort();
                if let Err(e) = task.await {
                    if !e.is_cancelled() {
                        tracing::error!(error = %e, "lorehub bridge: the aborted bridge task ended abnormally");
                    }
                }
                false
            }
        }
    }
}
