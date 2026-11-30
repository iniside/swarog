//! The purge of a deleted player or client: `authz.player-deleted.v1` and
//! `authz.client-deleted.v1` plant a tombstone, and the shared `player-purge` schedule drains
//! them, deleting that principal's grants and global roles.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bus::{Delivery, TxHandler};
use futures::future::BoxFuture;
use sqlx::PgConnection;

use crate::service::{Service, CLIENT, USER};
use crate::store::{client_lock_key, player_lock_key};

/// Plants the tombstone only. `Genesis`: a lost deletion leaks the player's rows for good,
/// while a redelivery is a no-op. The id and start position are a durable contract.
pub(crate) const TOMBSTONE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "authz.player-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// Plants a deleted client's tombstone only, as [`TOMBSTONE_SUB`] does a player's. The id and
/// start position are a durable contract.
pub(crate) const CLIENT_TOMBSTONE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "authz.client-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// The sweep, on its own subscription so a paused sweep never stalls the tombstone. The id and
/// start position are a durable contract.
pub(crate) const PURGE_SWEEP_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "authz.purge-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PURGE_SCHEDULE_NAME: &str = schedulerevents::schedule_names::PLAYER_PURGE;

/// Players one fire claims, and so the player locks its delivery transaction holds.
pub(crate) const PLAYERS_PER_FIRE: i64 = 64;

/// Clients one fire claims, and so the client locks its delivery transaction holds.
pub(crate) const CLIENTS_PER_FIRE: i64 = 64;

/// Past this a fire stops at a principal boundary; the principals swept so far commit with
/// the checkpoint and the next fire resumes.
pub(crate) const SWEEP_BUDGET: Duration = Duration::from_secs(5);

/// The `name` of a `scheduler.fired` payload.
#[derive(serde::Deserialize)]
struct FiredName {
    name: String,
}

impl Service {
    /// Sweeps up to [`CLIENTS_PER_FIRE`] deleted clients, then up to [`PLAYERS_PER_FIRE`] deleted
    /// players, on the handed delivery connection, so every delete and `swept_at` stamp commits
    /// with the subscription checkpoint; past `budget` ([`SWEEP_BUDGET`] in production) it stops
    /// at a principal boundary.
    pub(crate) async fn sweep_purged(&self, conn: &mut PgConnection, budget: Duration) -> Result<(), bus::Error> {
        // Advisory locks: each write takes at most one principal lock, after its resource lock,
        // and the sweep takes no resource lock and its principal locks clients first, then
        // players, each in id order. Row locks: the sweep holds its principals' rows in that
        // order, every other grant or global role writer locks at most one row, and a resource
        // drop locks its rows in that same order ("client" sorts before "user", a client id
        // sorts bytewise in its `COLLATE "C"` column, a canonical uuid's text sorts bytewise as
        // the uuid). So no wait cycle forms.
        let started = Instant::now();
        let mut swept = 0;
        let clients = self
            .store
            .claim_purged_clients_tx(&mut *conn, CLIENTS_PER_FIRE)
            .await
            .map_err(bus::Error::transport)?;
        for client_id in &clients {
            self.store
                .lock_tx(&mut *conn, client_lock_key(client_id))
                .await
                .map_err(bus::Error::transport)?;
            self.store
                .sweep_client_tx(&mut *conn, CLIENT, client_id)
                .await
                .map_err(bus::Error::transport)?;
            swept += 1;
            if spent(started, budget, swept) {
                return Ok(());
            }
        }
        let players = self
            .store
            .claim_purged_players_tx(&mut *conn, PLAYERS_PER_FIRE)
            .await
            .map_err(bus::Error::transport)?;
        for player_id in &players {
            self.store
                .lock_tx(&mut *conn, player_lock_key(player_id))
                .await
                .map_err(bus::Error::transport)?;
            self.store
                .sweep_player_tx(&mut *conn, USER, player_id)
                .await
                .map_err(bus::Error::transport)?;
            swept += 1;
            if spent(started, budget, swept) {
                return Ok(());
            }
        }
        Ok(())
    }
}

/// Whether the fire is past `budget`, warning when it is.
fn spent(started: Instant, budget: Duration, swept: usize) -> bool {
    if started.elapsed() < budget {
        return false;
    }
    tracing::warn!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        swept,
        "authz: purge sweep hit its budget, resuming next fire"
    );
    true
}

/// The raw `scheduler.fired` sink: sweeps on [`PURGE_SCHEDULE_NAME`], ignores every other name.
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
            self.svc.sweep_purged(conn, SWEEP_BUDGET).await
        })
    }
}
