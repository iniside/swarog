//! `notifications` — the player-facing in-app inbox: one append-mostly table of messages
//! addressed to exactly one player each, read and mutated only by that player.
//!
//! [`Service::deliver_on`] is the single insert authority. It runs a whole delivery on a
//! CALLER-OWNED connection and never touches transaction control, so operator mail (a
//! pool-owned transaction) and the durable fan-in (the event plane's handed delivery
//! transaction) share one implementation and one input policy.
//!
//! `migrate` refuses an existing `notifications.messages` that lacks any column
//! `SCHEMA_DDL` declares for it (read from the DDL text, `message_columns`): the remedy is
//! `DROP SCHEMA notifications CASCADE` and a fresh boot, no data migration.

mod admin;
pub mod conformance;
mod projection;
mod service;
mod store;
#[cfg(test)]
mod admin_tests;
#[cfg(test)]
mod tests;

use store::*;

pub use service::Service;

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Ddl, Module};
use notificationsapi::Player;

/// The column CHECKs below are `octet_length`, not `char_length`, because their Rust twins
/// (`notificationsapi::MAX_*_BYTES`, enforced in [`Service::deliver_on`]) are `str::len()`
/// BYTE counts — a 200-character multibyte title is more than 200 octets. The CHECK is the
/// class fail-safe UNDER those caps, not a second policy, and a bump on one side without
/// the other turns a 400 into an unmapped 23514 (a 500).
///
/// The unique index on `source_event_id` is the ONE dedup authority both write paths share:
/// durable delivery is already exactly-once for a `TransactionalPg` consumer, so its job
/// there is to make an operator re-drive (`eventctl`) idempotent rather than duplicate a
/// player's inbox, and operator mail rides the same column under the render-time
/// `admin-send-mail-` key prefix that keeps the two key spaces disjoint — a prefix a
/// `gen_random_uuid()::text` `event_id` cannot contain. It is PARTIAL as the class fail-safe
/// under `service::validate_new`, which REFUSES a keyless write: a NULL here would opt its
/// row out of dedup entirely, so an operator re-drive would append a second copy.
///
/// `notifications_created_at_idx` exists for the retention sweep alone: `created_at` is not
/// the leading column of the inbox index, so without it the daily prune seq-scans the whole
/// table inside a delivery transaction bounded by `ASYNCEVENTS_HANDLER_TIMEOUT`.
///
/// `player_id` is a plain id column (no cross-module FK) but a `uuid`, matching every other
/// module that carries one, and every statement binds `$n::uuid`. That cast is TOLERANT — an
/// uppercase, braced or unhyphenated spelling folds onto one player — which serves the
/// operator send-mail form: a pasted Windows-style `{ABC…}` id addresses the inbox its owner
/// reads instead of writing a row nobody can ever see, and a genuine typo is a loud 22P02.
/// The DURABLE path is deliberately stricter and never reaches the cast: see
/// `projection::deliverable_player_id` for why a delivery transaction cannot afford one.
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS notifications;

CREATE TABLE IF NOT EXISTS notifications.messages (
	id              uuid        PRIMARY KEY,
	player_id       uuid        NOT NULL,
	kind            text        NOT NULL,
	title           text        NOT NULL,
	body            text        NOT NULL,
	created_at      timestamptz NOT NULL DEFAULT now(),
	read_at         timestamptz,
	source_event_id text,
	actor_handle    text        NOT NULL DEFAULT '',
	repository      text        NOT NULL DEFAULT '',
	subject         text        NOT NULL DEFAULT '',
	file            text        NOT NULL DEFAULT '',
	line            bigint      NOT NULL DEFAULT 0,
	CONSTRAINT notifications_title_len_check CHECK (octet_length(title) <= 200),
	CONSTRAINT notifications_body_len_check  CHECK (octet_length(body)  <= 4000),
	CONSTRAINT notifications_kind_len_check  CHECK (octet_length(kind)  <= 64),
	CONSTRAINT notifications_actor_handle_len_check CHECK (octet_length(actor_handle) <= 256),
	CONSTRAINT notifications_repository_len_check   CHECK (octet_length(repository)   <= 64),
	CONSTRAINT notifications_subject_len_check      CHECK (octet_length(subject)      <= 64),
	CONSTRAINT notifications_file_len_check         CHECK (octet_length(file)         <= 1024)
);

CREATE TABLE IF NOT EXISTS notifications.purged_players (
	player_id  uuid        PRIMARY KEY,
	handle     text        NOT NULL DEFAULT '',
	created_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);"#;

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> opsapi::Error {
    opsapi::Error::internal(e.to_string())
}

pub struct NotificationsModule {
    svc: OnceLock<Arc<Service>>,
}

impl Default for NotificationsModule {
    fn default() -> Self {
        NotificationsModule::new()
    }
}

impl NotificationsModule {
    pub fn new() -> NotificationsModule {
        NotificationsModule {
            svc: OnceLock::new(),
        }
    }

    fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("notifications.register must run before init/migrate")
            .clone()
    }
}

#[async_trait]
impl Module for NotificationsModule {
    fn name(&self) -> &str {
        "notifications"
    }

    /// Empty: the inbox consumes no sync capability. Retention is read from
    /// `NOTIFICATIONS_RETENTION_DAYS` rather than `dyn Config`, and the fan-in arrives over
    /// durable events, which are never a declared requirement.
    fn requires(&self) -> Vec<String> {
        vec![]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("notifications requires a DB pool"))?
            .clone();
        let svc = Arc::new(Service::new(pool, ctx.push().clone()));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("notifications.register ran twice"))?;

        ctx.registry()
            .provide::<dyn Player>(notificationsapi::player_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("notifications requires a DB pool"))?;
        migrate_in(pool, "notifications").await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let retention_days = projection::retention_days_from_env()?;
        let svc = self.svc();

        // Independent subscriptions, each with its own checkpoint (audit's shape): one
        // topic's poison event must never stall another's cursor.
        let credit_svc = svc.clone();
        ctx.bus().on_tx(
            projection::WALLET_CHANGED_SUB,
            &walletevents::CHANGED,
            move |delivery, e: walletevents::Changed| {
                projection::on_wallet_changed(credit_svc.clone(), delivery, e)
            },
        );

        let promoted_svc = svc.clone();
        ctx.bus().on_tx(
            projection::PLAYER_PROMOTED_SUB,
            &accountsevents::PLAYER_PROMOTED,
            move |delivery, e: accountsevents::PlayerPromoted| {
                projection::on_player_promoted(promoted_svc.clone(), delivery, e)
            },
        );

        let requested_svc = svc.clone();
        ctx.bus().on_tx(
            projection::FRIEND_REQUESTED_SUB,
            &friendsevents::REQUESTED,
            move |delivery, e: friendsevents::Requested| {
                projection::on_friend_requested(requested_svc.clone(), delivery, e)
            },
        );

        let accepted_svc = svc.clone();
        ctx.bus().on_tx(
            projection::FRIEND_ACCEPTED_SUB,
            &friendsevents::ACCEPTED,
            move |delivery, e: friendsevents::Accepted| {
                projection::on_friend_accepted(accepted_svc.clone(), delivery, e)
            },
        );

        let purge_svc = svc.clone();
        ctx.bus().on_tx(
            projection::PLAYER_DELETED_SUB,
            &accountsevents::PLAYER_DELETED,
            move |delivery, e: accountsevents::PlayerDeleted| {
                projection::on_player_deleted(purge_svc.clone(), delivery, e)
            },
        );

        let prune: Arc<dyn bus::TxHandler> = Arc::new(projection::PruneHandler { retention_days });
        ctx.bus()
            .on_tx_raw(projection::PRUNE_SUB, schedulerevents::FIRED.topic(), prune);

        let purge_sweep: Arc<dyn bus::TxHandler> =
            Arc::new(projection::PurgeSweepHandler { svc: svc.clone() });
        ctx.bus().on_tx_raw(
            projection::PURGE_SWEEP_SUB,
            schedulerevents::FIRED.topic(),
            purge_sweep,
        );

        for op in notificationsapi::player_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }

        // Contributed UNCONDITIONALLY — topology-blind: `app::run` applies it iff this
        // process serves an internal edge; in the monolith it is never applied.
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                notificationsrpc::player_rpc::register_server(server, svc.clone());
            }),
        );

        ctx.contribute(
            opsapi::DESCRIBE_SLOT,
            notificationsrpc::player_rpc::describe(),
        );

        // Contributed unconditionally: whichever process hosts notifications serves its admin panels.
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::NotificationsAdmin::new(self.svc()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        Ok(())
    }
}

/// `migrate` with the schema whose existing `messages` table is checked named, so a test
/// can point the check at a scratch schema. The DDL that follows is always `SCHEMA_DDL`.
pub(crate) async fn migrate_in(pool: &sqlx::PgPool, schema: &str) -> anyhow::Result<()> {
    refuse_stale_messages(pool, schema).await?;
    Ddl::new(pool)
        .sql(SCHEMA_DDL)
        .index(
            "notifications.notifications_source_event_idx",
            "CREATE UNIQUE INDEX notifications_source_event_idx \
             ON notifications.messages (source_event_id) WHERE source_event_id IS NOT NULL",
        )
        .index(
            "notifications.notifications_inbox_idx",
            "CREATE INDEX notifications_inbox_idx \
             ON notifications.messages (player_id, created_at DESC, id DESC)",
        )
        .index(
            "notifications.notifications_created_at_idx",
            "CREATE INDEX notifications_created_at_idx \
             ON notifications.messages (created_at)",
        )
        .index(
            "notifications.purged_players_pending_idx",
            "CREATE INDEX purged_players_pending_idx \
             ON notifications.purged_players (player_id) WHERE swept_at IS NULL",
        )
        .run()
        .await?;
    Ok(())
}

/// The columns `SCHEMA_DDL` declares for `notifications.messages`, read from the DDL text
/// itself: `CREATE TABLE IF NOT EXISTS` keeps an older table as it is, so every declared
/// column is required of an existing one and a column added to the DDL needs no second list.
pub(crate) fn message_columns() -> anyhow::Result<Vec<&'static str>> {
    const HEAD: &str = "CREATE TABLE IF NOT EXISTS notifications.messages (";
    const TABLE_CONSTRAINTS: [&str; 6] =
        ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN", "EXCLUDE"];
    let start = SCHEMA_DDL
        .find(HEAD)
        .ok_or_else(|| anyhow::anyhow!("SCHEMA_DDL has no `{HEAD}`"))?
        + HEAD.len();
    let mut columns = Vec::new();
    let mut entry = start;
    let mut depth = 0usize;
    for (offset, ch) in SCHEMA_DDL[start..].char_indices() {
        let at = start + offset;
        let closed = match ch {
            '(' => {
                depth += 1;
                false
            }
            ')' if depth == 0 => true,
            ')' => {
                depth -= 1;
                false
            }
            ',' if depth == 0 => false,
            _ => continue,
        };
        if ch == ',' || closed {
            let first = SCHEMA_DDL[entry..at].split_whitespace().next().unwrap_or("");
            let table_constraint = TABLE_CONSTRAINTS.iter().any(|kw| first.eq_ignore_ascii_case(kw));
            if !first.is_empty() && !table_constraint {
                columns.push(first);
            }
            entry = at + 1;
        }
        if closed {
            return Ok(columns);
        }
    }
    anyhow::bail!("SCHEMA_DDL's notifications.messages column list is never closed")
}

/// Refuses an existing `{schema}.messages` without one of [`message_columns`]; an absent
/// table passes. The remedy is a wipe, never an `ALTER`.
async fn refuse_stale_messages(pool: &sqlx::PgPool, schema: &str) -> anyhow::Result<()> {
    let columns = message_columns()?;
    let missing: Option<String> = sqlx::query_scalar(
        "SELECT c FROM unnest($2::text[]) AS c \
          WHERE EXISTS (SELECT 1 FROM information_schema.tables \
                         WHERE table_schema = $1 AND table_name = 'messages') \
            AND NOT EXISTS (SELECT 1 FROM information_schema.columns \
                             WHERE table_schema = $1 AND table_name = 'messages' \
                               AND column_name = c) \
          LIMIT 1",
    )
    .bind(schema)
    .bind(&columns[..])
    .fetch_optional(pool)
    .await?;
    if let Some(column) = missing {
        anyhow::bail!(
            "notifications: {schema}.messages has no {column} column. \
             Remedy: DROP SCHEMA {schema} CASCADE; and reboot."
        );
    }
    Ok(())
}
