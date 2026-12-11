use std::sync::Arc;

use bus::{AnyTx, Delivery, TxHandler};
use futures::future::BoxFuture;
use sqlx::PgConnection;

use crate::service::Service;

/// The purge sweep's consumer-owned subscription id — a durable contract; renaming it
/// abandons the checkpoint. Separate from `characters.user-deleted.v1` so a paused sweep
/// never stalls the tombstone, and vice versa. `Genesis` because the sweep must run on a boot
/// that has never subscribed before.
pub(crate) const PURGE_SWEEP_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "characters.purge-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

/// ONE schedule for every module holding a `purged_users` table: the purge-latency promise
/// is a maximum across all of them, so a per-module name would let an operator accelerate
/// some and leave the rest slower.
pub(crate) const PURGE_SCHEDULE_NAME: &str = schedulerevents::schedule_names::USER_PURGE;

/// Users one fire may sweep, and therefore the transaction-scoped advisory locks the
/// delivery transaction accumulates: each user swept keeps that user's creates blocked
/// until the fire commits. It is equally the claim statement's `LIMIT`, so one constant
/// decides both; a backlog above 64 users per fire drains over several fires.
pub(crate) const CHARACTERS_USERS_PER_FIRE: i64 = 64;

/// The sweep's whole wall-clock budget. Exhausting it ends the fire with the users swept so
/// far KEPT — they commit with the subscription checkpoint and the next fire resumes from
/// there. A module may not read the plane's env, so it is a bare constant; the operator
/// constraint that comes with it is that `ASYNCEVENTS_HANDLER_TIMEOUT` must stay above 5s
/// (default 10s, and nothing in the tree sets it), below which the plane terminates the
/// delivery backend instead and 20 such fires pause the subscription.
pub(crate) const SWEEP_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// Just the `name` of a `scheduler.fired` payload: the sweep subscribes by the contract's
/// topic const without importing the producer's payload type.
#[derive(serde::Deserialize)]
struct FiredName {
    name: String,
}

impl Service {
    /// Drains the tombstones planted on `user.deleted`: every purged user's characters are
    /// deleted and one `character.deleted` is emitted per row. Every delete, every emit, every
    /// `swept_at` stamp and the subscription checkpoint commit together on the handed delivery
    /// tx.
    ///
    /// The emit is the CASCADE, not a courtesy: `character.deleted` is the only writer of
    /// `inventory.wiped_characters`, itself the only guard against a late `character.created`
    /// resurrecting a deleted character's holdings. It carries the `RETURNING` values, never a
    /// prior read, so a redelivery — which deletes nothing — emits nothing.
    ///
    /// `list_by_user` is deliberately not used: it truncates at `LIST_HARD_LIMIT`, which
    /// would leave a user's surplus characters behind permanently.
    pub(crate) async fn sweep_purged_users(
        &self,
        conn: &mut PgConnection,
    ) -> Result<(), bus::Error> {
        let started = std::time::Instant::now();
        // `ORDER BY` names the TABLE's `user_id`: unqualified it binds to the
        // `user_id::text` output column, which `purged_users_pending_idx` can serve as
        // neither the ordering nor an index condition, leaving a seq scan plus a sort inside
        // the delivery tx.
        let due: Vec<(String,)> = sqlx::query_as(
            "SELECT user_id::text FROM characters.purged_users \
              WHERE swept_at IS NULL \
              ORDER BY characters.purged_users.user_id \
              LIMIT $1 FOR UPDATE SKIP LOCKED",
        )
        .bind(CHARACTERS_USERS_PER_FIRE)
        .fetch_all(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
        for (swept, (user_id,)) in due.iter().enumerate() {
            self.store
                .lock_user_tx(&mut *conn, user_id)
                .await
                .map_err(bus::Error::transport)?;
            let removed: Vec<(String, String)> = sqlx::query_as(
                "DELETE FROM characters.characters WHERE user_id = $1::uuid \
                 RETURNING id::text, user_id::text",
            )
            .bind(user_id)
            .fetch_all(&mut *conn)
            .await
            .map_err(bus::Error::transport)?;
            for (character_id, canonical_user_id) in removed {
                let evt = charactersevents::Deleted {
                    character_id,
                    user_id: canonical_user_id,
                };
                self.bus
                    .emit_tx(AnyTx::new(&mut *conn), &charactersevents::DELETED, &evt)
                    .await
                    .map_err(bus::Error::transport)?;
            }
            sqlx::query(
                "UPDATE characters.purged_users SET swept_at = now() \
                  WHERE user_id = $1::uuid",
            )
            .bind(user_id)
            .execute(&mut *conn)
            .await
            .map_err(bus::Error::transport)?;
            // The budget is spent only at a user boundary — after the emits and the
            // stamp, never between a row's delete and the `character.deleted` that
            // cascades it. Resumption is therefore at USER granularity: one user
            // whose single `DELETE … RETURNING` outruns `ASYNCEVENTS_HANDLER_TIMEOUT`
            // fails identically every retry and pauses this subscription.
            if started.elapsed() >= SWEEP_BUDGET {
                tracing::warn!(
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    swept = swept + 1,
                    "characters: purge sweep hit its budget — resuming next fire"
                );
                return Ok(());
            }
        }
        Ok(())
    }
}

pub(crate) struct PurgeSweepHandler {
    pub(crate) svc: Arc<Service>,
}

impl TxHandler for PurgeSweepHandler {
    fn call<'a>(
        &'a self,
        mut delivery: Delivery<'a>,
        payload: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), bus::Error>> {
        Box::pin(async move {
            let conn = delivery.tx.downcast::<PgConnection>()?;
            let fired: FiredName = serde_json::from_slice(&payload).map_err(bus::Error::from)?;
            if fired.name != PURGE_SCHEDULE_NAME {
                return Ok(());
            }
            self.svc.sweep_purged_users(conn).await
        })
    }
}
