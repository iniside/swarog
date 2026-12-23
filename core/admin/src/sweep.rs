//! Deletes expired `admin.forms` and `admin.reveals` rows on a timer, so a row holding a
//! user's text does not wait on a quiet portal for the next form or flash. Every process
//! hosting the module runs its own timer; a batch skips rows another process has locked.
//!
//! The timer is the module's own task, not a `scheduler.fired` subscription: a `core/`
//! crate depends on no `api/` contract crate.

use std::time::Duration;

use sqlx::PgPool;

use crate::engine::forms;

/// How long past its expiry a row may stay while nobody uses the portal.
const INTERVAL: Duration = Duration::from_secs(60);

/// The most rows one DELETE takes.
pub(crate) const BATCH: u64 = 500;

/// Deletes batches of expired rows until one comes back short. A failure is logged by the
/// prune that hit it and leaves the rest for the next tick.
pub(crate) async fn drain(pool: &PgPool) {
    while forms::prune(pool).await == BATCH {}
    while crate::prune_expired_reveals(pool).await == BATCH {}
}

/// Drains at once, then every `interval`, until the handle is aborted.
pub(crate) fn spawn_every(pool: PgPool, interval: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            drain(&pool).await;
        }
    })
}

/// [`spawn_every`] at [`INTERVAL`].
pub(crate) fn spawn(pool: PgPool) -> tokio::task::JoinHandle<()> {
    spawn_every(pool, INTERVAL)
}
