//! `friends` — the social graph. One row per player PAIR, canonically ordered
//! (`low_id < high_id`), so symmetry and pair-uniqueness are database facts: either player
//! addresses the SAME row, and the unique index — not a read-then-write — is what makes a
//! crossing pair of requests one relation.
//!
//! `requester_id` is separate because the pair is symmetric while the TRANSITIONS are not:
//! only the party who did not author a pending request may answer it. Which side of the pair
//! that is depends on uuid ordering, so every consent predicate tests `requester_id`, never
//! `high_id`.
//!
//! The domain write and its durable event append commit in ONE transaction — the event is
//! durable iff the relation change is.

mod admin;
pub mod conformance;
mod projection;
mod service;
mod store;
#[cfg(test)]
mod tests;

pub use service::Service;

use std::sync::{Arc, OnceLock};

use accountsapi::Directory;
use async_trait::async_trait;
use friendsapi::Player;
use lifecycle::{Context, Ddl, Module};

/// `CHECK (low_id < high_id)` plus `friends_pair_idx` are the pair authority: the ordered
/// pair is computed in SQL (`least`/`greatest`) by every statement, so a caller's spelling of
/// an id can never decide which column it lands in.
///
/// The two side indexes serve the two branches of the paged UNION ALL; a single `low_id = $1
/// OR high_id = $1` is a BitmapOr plus a sort that `LIMIT n+1` does not bound.
///
/// Plain `uuid` columns, no cross-module FK (constraint #10).
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS friends;
CREATE TABLE IF NOT EXISTS friends.edges (
    id           uuid PRIMARY KEY,
    low_id       uuid NOT NULL,
    high_id      uuid NOT NULL,
    requester_id uuid NOT NULL,
    state        text NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    accepted_at  timestamptz,
    CONSTRAINT friends_pair_ordered CHECK (low_id < high_id),
    CONSTRAINT friends_state_check  CHECK (state IN ('pending','accepted'))
);
CREATE TABLE IF NOT EXISTS friends.purged_players (
    player_id  uuid PRIMARY KEY,
    handle     text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now(),
    swept_at   timestamptz
);"#;

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> opsapi::Error {
    opsapi::Error::internal(e.to_string())
}

pub struct Friends {
    svc: OnceLock<Arc<Service>>,
}

impl Default for Friends {
    fn default() -> Self {
        Friends::new()
    }
}

impl Friends {
    pub fn new() -> Friends {
        Friends {
            svc: OnceLock::new(),
        }
    }

    fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("friends.register must run before init/migrate")
            .clone()
    }
}

#[async_trait]
impl Module for Friends {
    fn name(&self) -> &str {
        "friends"
    }

    /// `accounts` is a hard sync dependency: every op resolves an invite target or hydrates
    /// a page through `accountsapi::Directory`. A process hosting friends without the
    /// accounts capability FAILS STARTUP (`app::validate_requires`).
    fn requires(&self) -> Vec<String> {
        vec!["accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("friends requires a DB pool"))?
            .clone();
        let svc = Arc::new(Service::new(pool, ctx.bus().clone()));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("friends.register ran twice"))?;

        ctx.registry()
            .provide::<dyn Player>(friendsapi::player_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("friends requires a DB pool"))?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .index(
                "friends.friends_pair_idx",
                "CREATE UNIQUE INDEX friends_pair_idx ON friends.edges (low_id, high_id)",
            )
            .index(
                "friends.friends_low_idx",
                "CREATE INDEX friends_low_idx \
                 ON friends.edges (low_id,  state, created_at DESC, id DESC)",
            )
            .index(
                "friends.friends_high_idx",
                "CREATE INDEX friends_high_idx \
                 ON friends.edges (high_id, state, created_at DESC, id DESC)",
            )
            // Serves count_authored_pending_tx (the MAX_PENDING_OUTSTANDING cap); not partial, the state is a bind.
            .index(
                "friends.friends_requester_idx",
                "CREATE INDEX friends_requester_idx ON friends.edges (requester_id, state)",
            )
            .index(
                "friends.purged_players_pending_idx",
                "CREATE INDEX purged_players_pending_idx \
                 ON friends.purged_players (player_id) WHERE swept_at IS NULL",
            )
            .run()
            .await?;
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();

        // Phase 2: in the split a `remote::Stub` swaps an edge-backed client under the SAME
        // key, so this line is topology-blind.
        let directory = ctx
            .registry()
            .require::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY);
        let _ = svc.directory.set(directory);

        for op in friendsapi::player_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }

        // Contributed UNCONDITIONALLY — topology-blind: `app::run` applies it iff this
        // process serves an internal edge.
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                friendsrpc::player_rpc::register_server(server, svc.clone());
            }),
        );

        ctx.contribute(opsapi::DESCRIBE_SLOT, friendsrpc::player_rpc::describe());

        // Contributed unconditionally: whichever process hosts friends serves its admin panels.
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::FriendsAdmin::new(self.svc()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);

        // The purge tombstone, planted on the HANDED delivery conn so it commits with the
        // subscription checkpoint, and does no other work: nothing bounds a player's
        // accepted edges, while `ASYNCEVENTS_HANDLER_TIMEOUT` bounds this handler at 10s,
        // so deleting them here could make no progress and burn failures toward the plane's
        // pause threshold. The deleting (and its `friend.removed` emits) belongs to the
        // scheduled sweep, which resumes across fires at player granularity; this row is
        // that sweep's work item and, once swept, the permanent record that this player is
        // gone — redelivery is `ON CONFLICT DO NOTHING`, never a reset of `swept_at`.
        //
        // `Genesis`, not `AfterRegistration`: a lost deletion is a permanent retention leak
        // with no repair path, while a redelivery into an already-tombstoned module is a
        // no-op. The id and the start position are an IMMUTABLE contract (`spec_hash`).
        let purger = self.svc();
        ctx.bus().on_tx(
            bus::SubscriptionSpec {
                id: "friends.player-deleted.v1",
                start: bus::StartPosition::Genesis,
            },
            &accountsevents::PLAYER_DELETED,
            move |mut delivery, e: accountsevents::PlayerDeleted| {
                let purger = purger.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purger
                        .store
                        .plant_purged_player_tx(conn, &e.player_id, &e.handle)
                        .await
                        .map_err(bus::Error::transport)
                })
            },
        );

        // The drain of what that tombstone records, on its OWN subscription: a raw sink on
        // `scheduler.fired` guarding on the shared `player-purge` name.
        let sweeper: Arc<dyn bus::TxHandler> = Arc::new(projection::PurgeSweepHandler {
            svc: self.svc(),
        });
        ctx.bus().on_tx_raw(
            projection::PURGE_SWEEP_SUB,
            schedulerevents::FIRED.topic(),
            sweeper,
        );
        Ok(())
    }
}
