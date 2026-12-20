//! The delivery worker: every second up to [`MAX_IN_FLIGHT`] lanes each take a send permit, lease a
//! due delivery, check its subscription and its creator's read action outside any transaction, send
//! it and write the outcome; beside them, housekeeping prunes rows past the retention every hour and
//! refreshes the gauges. Delivery is at least once: a
//! worker that dies between the send and the write leaves the row to be leased and sent again
//! under the same `webhook-id` once the lease runs out. Log delivery and subscription ids, never
//! a URL.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use authzapi::{AuthzQuery, Principal, PrincipalKind};
use prometheus::{Gauge, IntCounter, IntGauge};
use sealing::Kek;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::outbox::{self, Claimed, LostAccess, Next};
use crate::send::{Outbound, Permit, Sent, MAX_IN_FLIGHT, SEND_BUDGET};

/// The wait after each failed send: 5 s, 5 min, 30 min, 2 h, 5 h, 10 h, 6 h; a failure past the
/// last parks the delivery.
pub(crate) const RETRY_SCHEDULE: [Duration; 7] = [
    Duration::from_secs(5),
    Duration::from_secs(5 * 60),
    Duration::from_secs(30 * 60),
    Duration::from_secs(2 * 3600),
    Duration::from_secs(5 * 3600),
    Duration::from_secs(10 * 3600),
    Duration::from_secs(6 * 3600),
];

const INTERVAL: Duration = Duration::from_secs(1);
const AUTHZ_DEADLINE: Duration = Duration::from_secs(5);
/// When an authz answer did not come, the secret did not open, or the creator changed after the check.
const UNCHECKED_RETRY: Duration = Duration::from_secs(30);
/// Bounds one database step of a lane as a whole: the connection, every statement and the commit.
const DB_DEADLINE: Duration = Duration::from_secs(5);
/// Room for what the phases leave out: the claim's own statements after its `now()`, and timers that
/// fire late.
const LEASE_MARGIN: Duration = Duration::from_secs(15);
/// Covers what runs after a claim, each phase bounded: the subscription read, the creator check, the
/// send and one outcome write, plus [`LEASE_MARGIN`]. The lane holds its send permit before it
/// claims, so no permit wait runs under the lease, and a live lane never loses it.
pub(crate) const LEASE: Duration = Duration::from_secs(
    DB_DEADLINE.as_secs()
        + AUTHZ_DEADLINE.as_secs()
        + SEND_BUDGET.as_secs()
        + DB_DEADLINE.as_secs()
        + LEASE_MARGIN.as_secs(),
);
/// Bounds the prune's transaction and each of its statements.
const PRUNE_DEADLINE: Duration = Duration::from_secs(60);
/// A lane claims no new delivery past this into a pass.
const PASS_BUDGET: Duration = Duration::from_secs(60);
/// `/readyz` is red when no pass finished for this long.
const STALL_MAX: Duration = Duration::from_secs(3 * 60 + LEASE.as_secs());
const PRUNE_EVERY: Duration = Duration::from_secs(3600);
const GAUGES_EVERY: Duration = Duration::from_secs(30);
/// How long `stop` waits for the loop, under `core/app`'s 5 s module stop grace.
const STOP_GRACE: Duration = Duration::from_secs(4);

/// The wait before the next send once `attempts` sends failed; `None` parks. A `retry-after` in
/// seconds lengthens the scheduled wait up to the next entry's (none past the last), never shortens it.
pub(crate) fn next_after_failure(attempts: i32, retry_after: Option<Duration>) -> Option<Duration> {
    let index = usize::try_from(attempts - 1).ok()?;
    let scheduled = *RETRY_SCHEDULE.get(index)?;
    let cap = RETRY_SCHEDULE.get(index + 1).copied().unwrap_or(scheduled);
    Some(retry_after.map_or(scheduled, |r| scheduled.max(r.min(cap))))
}

/// Where a delivery goes after `sent` was its `attempts`-th send.
pub(crate) fn next(sent: &Sent, attempts: i32) -> Next {
    if sent.succeeded() {
        return Next::Delivered;
    }
    if sent.status == Some(410) {
        return Next::Gone;
    }
    match next_after_failure(attempts, sent.retry_after) {
        Some(delay) => Next::Retry(delay),
        None => Next::Park,
    }
}

fn counter(name: &str, help: &str) -> IntCounter {
    let c = IntCounter::new(name, help).expect("a valid webhooks counter");
    let _ = metrics::register(Box::new(c.clone()));
    c
}

fn attempts_total() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| counter("webhooks_delivery_attempts_total", "Webhook deliveries sent."))
}

fn failures_total() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        counter(
            "webhooks_delivery_failures_total",
            "Webhook sends that got no 2xx answer: a 3xx, 4xx, 5xx, a refused URL or a transport error.",
        )
    })
}

fn parked_gauge() -> &'static IntGauge {
    static G: OnceLock<IntGauge> = OnceLock::new();
    G.get_or_init(|| {
        let g = IntGauge::new("webhooks_deliveries_parked", "Webhook deliveries parked.").expect("a valid gauge");
        let _ = metrics::register(Box::new(g.clone()));
        g
    })
}

fn oldest_pending_gauge() -> &'static Gauge {
    static G: OnceLock<Gauge> = OnceLock::new();
    G.get_or_init(|| {
        let g = Gauge::new(
            "webhooks_oldest_pending_age_seconds",
            "How long the earliest due pending webhook delivery is past its next attempt (0: none is due).",
        )
        .expect("a valid gauge");
        let _ = metrics::register(Box::new(g.clone()));
        g
    })
}

/// The loop's health for `/readyz`.
#[derive(Clone)]
pub(crate) struct Liveness {
    dead: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    /// Seconds since `base` at the last finished pass; 0 until the loop starts.
    last_ok_secs: Arc<AtomicU64>,
    base: Arc<Instant>,
}

impl Default for Liveness {
    fn default() -> Liveness {
        Liveness {
            dead: Arc::default(),
            stopping: Arc::default(),
            last_ok_secs: Arc::default(),
            base: Arc::new(Instant::now()),
        }
    }
}

impl Liveness {
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.dead.load(Ordering::SeqCst) {
            return Err("the webhooks delivery loop died".to_string());
        }
        let last = self.last_ok_secs.load(Ordering::SeqCst);
        let now = self.base.elapsed().as_secs();
        if !self.stopping.load(Ordering::SeqCst) && last != 0 && now.saturating_sub(last) > STALL_MAX.as_secs() {
            return Err(format!(
                "no webhooks delivery pass finished in {}s",
                STALL_MAX.as_secs()
            ));
        }
        Ok(())
    }

    fn mark_ok(&self) {
        self.last_ok_secs
            .store(self.base.elapsed().as_secs().max(1), Ordering::SeqCst);
    }

    pub(crate) fn set_stopping(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn mark_dead_for_test(&self) {
        self.dead.store(true, Ordering::SeqCst);
    }
}

/// Begins a transaction whose statements each stop after `deadline` in Postgres.
async fn begin(pool: &PgPool, deadline: Duration) -> anyhow::Result<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(format!("{}ms", deadline.as_millis()))
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Gives up on `step` (a whole transaction: the connection, its statements and the commit) after
/// `deadline`.
async fn bounded<T>(deadline: Duration, step: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::time::timeout(deadline, step)
        .await
        .map_err(|_| anyhow::anyhow!("webhooks: a database step took over {deadline:?}"))?
}

/// Everything a pass needs, built once in `start`.
pub(crate) struct Worker {
    pub pool: PgPool,
    pub kek: Kek,
    pub authz: Arc<dyn AuthzQuery>,
    pub outbound: Arc<Outbound>,
    /// Keeps the claims to one subscription; `None` outside tests.
    pub only: Option<String>,
}

/// What [`Worker::deliver`] did with a claimed delivery.
#[derive(Debug, PartialEq)]
pub(crate) enum Done {
    Sent(Next),
    /// The subscription is disabled or the event type is no longer declared.
    Parked,
    CreatorLostAccess,
    /// No authz answer, the secret did not open, or the subscription changed after the creator
    /// check: due again later, nothing counted.
    Rescheduled,
    /// The subscription is gone, or the lease was lost before the write.
    Nothing,
}

impl Worker {
    /// Leases the earliest due delivery; the caller holds a send permit already.
    pub(crate) async fn claim(&self) -> anyhow::Result<Option<Claimed>> {
        bounded(DB_DEADLINE, async {
            let mut tx = begin(&self.pool, DB_DEADLINE).await?;
            let claimed = outbox::claim(&mut tx, LEASE, self.only.as_deref()).await?;
            tx.commit().await?;
            Ok(claimed)
        })
        .await
    }

    /// Checks, sends under `permit` and records one claimed delivery.
    pub(crate) async fn deliver(&self, permit: &Permit<'_>, c: &Claimed) -> anyhow::Result<Done> {
        let target = bounded(DB_DEADLINE, async {
            let mut tx = begin(&self.pool, DB_DEADLINE).await?;
            let target = outbox::send_target(&mut tx, &self.kek, &c.subscription_id, &c.event_type).await?;
            tx.commit().await?;
            Ok(target)
        })
        .await?;
        let Some(target) = target else {
            return Ok(Done::Nothing);
        };
        let (true, Some(creator), Some(read_action)) = (target.active, &target.creator_id, &target.read_action) else {
            let parked = bounded(DB_DEADLINE, async {
                let mut tx = begin(&self.pool, DB_DEADLINE).await?;
                let parked = outbox::park(&mut tx, c).await?;
                tx.commit().await?;
                Ok(parked)
            })
            .await?;
            return Ok(if parked { Done::Parked } else { Done::Nothing });
        };
        let principal = Principal {
            kind: PrincipalKind::User,
            id: creator.clone(),
        };
        let answer = tokio::time::timeout(
            AUTHZ_DEADLINE,
            self.authz
                .actions(principal, target.kind.clone(), Some(target.resource.clone())),
        )
        .await;
        let holds = match answer {
            Ok(Ok(held)) => held.global.iter().chain(&held.resource).any(|a| a == read_action),
            Ok(Err(e)) => {
                tracing::warn!(delivery = %c.id, subscription = %c.subscription_id, error = %e.msg,
                    "webhooks: authz failed; the delivery waits");
                return self.reschedule(c).await;
            }
            Err(_) => {
                tracing::warn!(delivery = %c.id, subscription = %c.subscription_id,
                    "webhooks: authz did not answer; the delivery waits");
                return self.reschedule(c).await;
            }
        };
        if !holds {
            let lost = bounded(DB_DEADLINE, async {
                let mut tx = begin(&self.pool, DB_DEADLINE).await?;
                let lost = match outbox::lose_access(&mut tx, c, creator).await? {
                    LostAccess::Changed => {
                        if outbox::reschedule(&mut tx, c, UNCHECKED_RETRY).await? {
                            Done::Rescheduled
                        } else {
                            Done::Nothing
                        }
                    }
                    LostAccess::Disabled => Done::CreatorLostAccess,
                    LostAccess::LeaseLost => Done::Nothing,
                };
                tx.commit().await?;
                Ok(lost)
            })
            .await?;
            match lost {
                Done::CreatorLostAccess => tracing::info!(delivery = %c.id, subscription = %c.subscription_id,
                    "webhooks: the creator lost the read action; the subscription is disabled"),
                Done::Rescheduled => tracing::info!(delivery = %c.id, subscription = %c.subscription_id,
                    "webhooks: the subscription changed after the creator check; the delivery waits"),
                _ => {}
            }
            return Ok(lost);
        }
        let Some(secret) = &target.secret else {
            tracing::error!(subscription = %c.subscription_id, "webhooks: the secret does not open under the KEK");
            return self.reschedule(c).await;
        };
        attempts_total().inc();
        let sent = self.outbound.send(permit, &target.url, secret, &c.id, &c.body).await;
        let next = next(&sent, c.attempts + 1);
        if next != Next::Delivered {
            failures_total().inc();
            tracing::info!(delivery = %c.id, subscription = %c.subscription_id, status = ?sent.status,
                error = ?sent.error, "webhooks: send failed");
        }
        let matched = bounded(DB_DEADLINE, async {
            let mut tx = begin(&self.pool, DB_DEADLINE).await?;
            let matched = outbox::record(&mut tx, c, &sent, &next).await?;
            tx.commit().await?;
            Ok(matched)
        })
        .await?;
        if !matched {
            tracing::warn!(delivery = %c.id, "webhooks: the lease ran out before the outcome was written");
            return Ok(Done::Nothing);
        }
        Ok(Done::Sent(next))
    }

    async fn reschedule(&self, c: &Claimed) -> anyhow::Result<Done> {
        let done = bounded(DB_DEADLINE, async {
            let mut tx = begin(&self.pool, DB_DEADLINE).await?;
            let done = outbox::reschedule(&mut tx, c, UNCHECKED_RETRY).await?;
            tx.commit().await?;
            Ok(done)
        })
        .await?;
        Ok(if done { Done::Rescheduled } else { Done::Nothing })
    }

    /// One lane: takes a send permit, then claims and delivers, until nothing is due, the pass
    /// budget is spent or `stop` flips. The permit comes first, since a lane that waited for one
    /// while holding a lease could lose it to another lane and send the same delivery beside it.
    async fn lane(&self, stop: &watch::Receiver<bool>, deadline: Instant) -> anyhow::Result<()> {
        while !*stop.borrow() && Instant::now() < deadline {
            let permit = self.outbound.permit().await;
            if *stop.borrow() || Instant::now() >= deadline {
                break;
            }
            let Some(c) = self.claim().await? else { break };
            self.deliver(&permit, &c).await?;
        }
        Ok(())
    }

    /// [`MAX_IN_FLIGHT`] lanes until nothing is due.
    pub(crate) async fn pass(&self, stop: &watch::Receiver<bool>) -> anyhow::Result<()> {
        let deadline = Instant::now() + PASS_BUDGET;
        let lanes = (0..MAX_IN_FLIGHT).map(|_| self.lane(stop, deadline));
        for result in futures::future::join_all(lanes).await {
            result?;
        }
        Ok(())
    }
}

async fn prune(pool: &PgPool) -> anyhow::Result<(u64, u64)> {
    bounded(PRUNE_DEADLINE, async {
        let mut tx = begin(pool, PRUNE_DEADLINE).await?;
        let pruned = outbox::prune(&mut tx).await?;
        tx.commit().await?;
        Ok(pruned)
    })
    .await
}

async fn gauges(pool: &PgPool) -> anyhow::Result<(i64, f64)> {
    bounded(DB_DEADLINE, async {
        let mut tx = begin(pool, DB_DEADLINE).await?;
        let read = outbox::gauges(&mut tx).await?;
        tx.commit().await?;
        Ok(read)
    })
    .await
}

/// Prunes every [`PRUNE_EVERY`] and refreshes the gauges every [`GAUGES_EVERY`], each bounded; it
/// runs beside the passes and never marks [`Liveness`], so a slow prune leaves readiness alone.
async fn housekeeping(pool: &PgPool) {
    let mut prune_tick = tokio::time::interval(PRUNE_EVERY);
    let mut gauges_tick = tokio::time::interval(GAUGES_EVERY);
    loop {
        tokio::select! {
            _ = prune_tick.tick() => match prune(pool).await {
                Ok((deliveries, attempts)) => {
                    tracing::info!(deliveries, attempts, "webhooks: pruned rows past the retention")
                }
                Err(e) => tracing::error!(error = %e, "webhooks: prune failed"),
            },
            _ = gauges_tick.tick() => match gauges(pool).await {
                Ok((parked, oldest)) => {
                    parked_gauge().set(parked);
                    oldest_pending_gauge().set(oldest);
                }
                Err(e) => tracing::error!(error = %e, "webhooks: gauges failed"),
            },
        }
    }
}

/// Resolves once `stop` is set or its sender is gone.
async fn stopped(mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        if stop.changed().await.is_err() {
            return;
        }
    }
}

async fn deliveries(worker: &Worker, liveness: &Liveness, mut stop: watch::Receiver<bool>) {
    let mut ticker = tokio::time::interval(INTERVAL);
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            _ = ticker.tick() => {}
        }
        if *stop.borrow() {
            break;
        }
        match worker.pass(&stop).await {
            Ok(()) => liveness.mark_ok(),
            Err(e) => tracing::error!(error = %e, "webhooks: delivery pass failed"),
        }
    }
}

async fn run_loop(worker: Worker, liveness: Liveness, stop: watch::Receiver<bool>) {
    liveness.mark_ok();
    let housekeeping = async {
        tokio::select! {
            _ = housekeeping(&worker.pool) => {}
            _ = stopped(stop.clone()) => {}
        }
    };
    tokio::join!(deliveries(&worker, &liveness, stop.clone()), housekeeping);
}

/// Spawns the loop; a panic, or an exit while the module runs, turns `/readyz` red.
pub(crate) fn spawn(worker: Worker, liveness: Liveness, stop: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
    use futures::FutureExt;
    tokio::spawn(async move {
        let result = std::panic::AssertUnwindSafe(run_loop(worker, liveness.clone(), stop))
            .catch_unwind()
            .await;
        if !liveness.stopping.load(Ordering::SeqCst) {
            tracing::error!(
                panicked = result.is_err(),
                "webhooks: the delivery loop exited while the module runs"
            );
            liveness.dead.store(true, Ordering::SeqCst);
        }
    })
}

/// Signals the loop and awaits it for [`STOP_GRACE`], then aborts it; an aborted send leaves its
/// delivery leased, to be sent again once the lease runs out.
pub(crate) async fn stop(stop_tx: Option<watch::Sender<bool>>, task: Option<tokio::task::JoinHandle<()>>) {
    if let Some(tx) = stop_tx {
        let _ = tx.send(true);
    }
    let Some(mut task) = task else { return };
    if tokio::time::timeout(STOP_GRACE, &mut task).await.is_err() {
        tracing::error!("webhooks: the delivery loop did not stop in time; aborting it");
        task.abort();
        let _ = task.await;
    }
}
