//! `notifications` — the user-facing in-app inbox: one append-mostly table of messages
//! addressed to exactly one user each, read and mutated only by that user.
//!
//! [`Service::deliver_on`] is the single insert authority. It runs a whole delivery on a
//! CALLER-OWNED connection and never touches transaction control, so operator mail (a
//! pool-owned transaction) and the durable fan-in (the event plane's handed delivery
//! transaction) share one implementation and one input policy.
//!
//! `migrate` refuses an existing `notifications.messages` that lacks a column `SCHEMA_DDL`
//! declares for it, or holds one of another type (read from `MESSAGE_COLUMNS` by
//! `message_columns`): the remedy is `DROP SCHEMA notifications CASCADE` and a fresh boot,
//! no data migration.

mod admin;
#[cfg(test)]
mod admin_tests;
pub mod conformance;
mod projection;
#[cfg(test)]
mod projection_tests;
mod review;
#[cfg(test)]
mod review_tests;
mod service;
mod store;
#[cfg(test)]
mod tests;
mod watch;
#[cfg(test)]
mod watch_tests;

use store::*;

pub use service::Service;

use std::sync::{Arc, LazyLock, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Ddl, Module};
use notificationsapi::User;

/// The `notifications.messages` column list of [`SCHEMA_DDL`], held apart so
/// [`message_columns`] reads it without touching the DDL. It reads it BY HAND, splitting at
/// top-level commas and taking each column's name and type word: no comment, no non-empty
/// string literal, no dollar quote and no quoted identifier may go inside this list (an empty `''` default
/// is the one quote it admits), and every type word used here needs a row in
/// [`DATA_TYPES`].
pub(crate) const MESSAGE_COLUMNS: &str = "
	id              uuid        PRIMARY KEY,
	user_id         uuid        NOT NULL,
	kind            text        NOT NULL,
	title           text        NOT NULL,
	body            text        NOT NULL,
	created_at      timestamptz NOT NULL DEFAULT now(),
	read_at         timestamptz,
	source_event_id text,
	actor_handle    text        NOT NULL DEFAULT '',
	repository      text        NOT NULL DEFAULT '',
	subject         text        NOT NULL DEFAULT '',
	number          bigint      NOT NULL DEFAULT 0,
	file            text        NOT NULL DEFAULT '',
	line            bigint      NOT NULL DEFAULT 0,
	CONSTRAINT notifications_title_len_check CHECK (octet_length(title) <= 200),
	CONSTRAINT notifications_body_len_check  CHECK (octet_length(body)  <= 4000),
	CONSTRAINT notifications_kind_len_check  CHECK (octet_length(kind)  <= 64),
	CONSTRAINT notifications_actor_handle_len_check CHECK (octet_length(actor_handle) <= 256),
	CONSTRAINT notifications_repository_len_check   CHECK (octet_length(repository)   <= 64),
	CONSTRAINT notifications_subject_len_check      CHECK (octet_length(subject)      <= 64),
	CONSTRAINT notifications_file_len_check         CHECK (octet_length(file)         <= 1024)
";

/// The column CHECKs in [`MESSAGE_COLUMNS`] are `octet_length`, not `char_length`, because their Rust twins
/// (`notificationsapi::MAX_*_BYTES`, enforced in [`Service::deliver_on`]) are `str::len()`
/// BYTE counts — a 200-character multibyte title is more than 200 octets. The CHECK is the
/// class fail-safe UNDER those caps, not a second policy, and a bump on one side without
/// the other turns a 400 into an unmapped 23514 (a 500).
///
/// The unique index on `source_event_id` is the ONE dedup authority both write paths share:
/// durable delivery is already exactly-once for a `TransactionalPg` consumer, so its job
/// there is to make an operator re-drive (`eventctl`) idempotent rather than duplicate a
/// user's inbox, and operator mail rides the same column under the render-time
/// `admin-send-mail-` key prefix that keeps the two key spaces disjoint — a prefix a
/// `gen_random_uuid()::text` `event_id` cannot contain. It is PARTIAL as the class fail-safe
/// under `service::validate_new`, which REFUSES a keyless write: a NULL here would opt its
/// row out of dedup entirely, so an operator re-drive would append a second copy.
///
/// `notifications_created_at_idx` exists for the retention sweep alone: `created_at` is not
/// the leading column of the inbox index, so without it the daily prune seq-scans the whole
/// table inside a delivery transaction bounded by `ASYNCEVENTS_HANDLER_TIMEOUT`.
///
/// `user_id` is a plain id column (no cross-module FK) but a `uuid`, matching every other
/// module that carries one, and every statement binds `$n::uuid`. That cast is TOLERANT — an
/// uppercase, braced or unhyphenated spelling folds onto one user — which serves the
/// operator send-mail form: a pasted Windows-style `{ABC…}` id addresses the inbox its owner
/// reads instead of writing a row nobody can ever see, and a genuine typo is a loud 22P02.
/// The DURABLE path is deliberately stricter and never reaches the cast: see
/// `projection::deliverable_user_id` for why a delivery transaction cannot afford one.
///
/// The `notifications.messages` column list is [`MESSAGE_COLUMNS`], which [`message_columns`]
/// reads by hand: no comment, string literal or quoted identifier goes inside it (see there).
static SCHEMA_DDL: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"
CREATE SCHEMA IF NOT EXISTS notifications;

CREATE TABLE IF NOT EXISTS notifications.messages ({MESSAGE_COLUMNS});

CREATE TABLE IF NOT EXISTS notifications.purged_users (
	user_id    uuid        PRIMARY KEY,
	handle     text        NOT NULL DEFAULT '',
	created_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);"#
    )
});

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
        NotificationsModule { svc: OnceLock::new() }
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
            .provide::<dyn User>(notificationsapi::user_rpc::REGISTRY_KEY, svc);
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
            move |delivery, e: walletevents::Changed| projection::on_wallet_changed(credit_svc.clone(), delivery, e),
        );

        let promoted_svc = svc.clone();
        ctx.bus().on_tx(
            projection::USER_PROMOTED_SUB,
            &accountsevents::USER_PROMOTED,
            move |delivery, e: accountsevents::UserPromoted| {
                projection::on_user_promoted(promoted_svc.clone(), delivery, e)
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
            projection::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            move |delivery, e: accountsevents::UserDeleted| projection::on_user_deleted(purge_svc.clone(), delivery, e),
        );

        let shipping_svc = svc.clone();
        ctx.bus().on_tx(
            projection::SHIPPING_STATUS_SUB,
            &shippingevents::STATUS_CHANGED,
            move |delivery, e: shippingevents::StatusChanged| {
                projection::on_shipping_status_changed(shipping_svc.clone(), delivery, e)
            },
        );

        // One subscription per `review.*` topic, each with its own checkpoint as above.
        let review_opened_svc = svc.clone();
        ctx.bus().on_tx(
            review::REVIEW_OPENED_SUB,
            &reviewevents::OPENED,
            move |delivery, e: reviewevents::Opened| {
                review::deliver_fan(review_opened_svc.clone(), delivery, review::opened_fan(e))
            },
        );

        let review_updated_svc = svc.clone();
        ctx.bus().on_tx(
            review::REVIEW_UPDATED_SUB,
            &reviewevents::UPDATED,
            move |delivery, e: reviewevents::Updated| {
                review::deliver_fan(review_updated_svc.clone(), delivery, review::updated_fan(e))
            },
        );

        let review_commented_svc = svc.clone();
        ctx.bus().on_tx(
            review::REVIEW_COMMENTED_SUB,
            &reviewevents::COMMENTED,
            move |delivery, e: reviewevents::Commented| {
                review::deliver_fan(review_commented_svc.clone(), delivery, review::commented_fan(e))
            },
        );

        let review_reviewed_svc = svc.clone();
        ctx.bus().on_tx(
            review::REVIEW_REVIEWED_SUB,
            &reviewevents::REVIEWED,
            move |delivery, e: reviewevents::Reviewed| {
                review::deliver_fan(review_reviewed_svc.clone(), delivery, review::reviewed_fan(e))
            },
        );

        let review_closed_svc = svc.clone();
        ctx.bus().on_tx(
            review::REVIEW_CLOSED_SUB,
            &reviewevents::CLOSED,
            move |delivery, e: reviewevents::Closed| {
                review::deliver_fan(review_closed_svc.clone(), delivery, review::closed_fan(e))
            },
        );

        let review_reopened_svc = svc.clone();
        ctx.bus().on_tx(
            review::REVIEW_REOPENED_SUB,
            &reviewevents::REOPENED,
            move |delivery, e: reviewevents::Reopened| {
                review::deliver_fan(review_reopened_svc.clone(), delivery, review::reopened_fan(e))
            },
        );

        let review_merged_svc = svc.clone();
        ctx.bus().on_tx(
            review::REVIEW_MERGED_SUB,
            &reviewevents::MERGED,
            move |delivery, e: reviewevents::Merged| {
                review::deliver_fan(review_merged_svc.clone(), delivery, review::merged_fan(e))
            },
        );

        let watch_svc = svc.clone();
        ctx.bus().on_tx(
            watch::WATCH_NOTIFIED_SUB,
            &lorehubevents::WATCH_NOTIFIED,
            move |delivery, e: lorehubevents::WatchNotified| watch::on_watch_notified(watch_svc.clone(), delivery, e),
        );

        let prune: Arc<dyn bus::TxHandler> = Arc::new(projection::PruneHandler { retention_days });
        ctx.bus()
            .on_tx_raw(projection::PRUNE_SUB, schedulerevents::FIRED.topic(), prune);

        let purge_sweep: Arc<dyn bus::TxHandler> = Arc::new(projection::PurgeSweepHandler { svc: svc.clone() });
        ctx.bus()
            .on_tx_raw(projection::PURGE_SWEEP_SUB, schedulerevents::FIRED.topic(), purge_sweep);

        for op in notificationsapi::user_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }

        // Contributed UNCONDITIONALLY — topology-blind: `app::run` applies it iff this
        // process serves an internal edge; in the monolith it is never applied.
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                notificationsrpc::user_rpc::register_server(server, svc.clone());
            }),
        );

        ctx.contribute(opsapi::DESCRIBE_SLOT, notificationsrpc::user_rpc::describe());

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
        .sql(&SCHEMA_DDL)
        .index(
            "notifications.notifications_source_event_idx",
            "CREATE UNIQUE INDEX notifications_source_event_idx \
             ON notifications.messages (source_event_id) WHERE source_event_id IS NOT NULL",
        )
        .index(
            "notifications.notifications_inbox_idx",
            "CREATE INDEX notifications_inbox_idx \
             ON notifications.messages (user_id, created_at DESC, id DESC)",
        )
        .index(
            "notifications.notifications_created_at_idx",
            "CREATE INDEX notifications_created_at_idx \
             ON notifications.messages (created_at)",
        )
        .index(
            "notifications.purged_users_pending_idx",
            "CREATE INDEX purged_users_pending_idx \
             ON notifications.purged_users (user_id) WHERE swept_at IS NULL",
        )
        .run()
        .await?;
    Ok(())
}

/// `information_schema.columns.data_type` for each type word the `notifications.messages`
/// column list of `SCHEMA_DDL` uses; [`message_columns`] refuses a word missing here.
pub(crate) const DATA_TYPES: [(&str, &str); 4] = [
    ("uuid", "uuid"),
    ("text", "text"),
    ("timestamptz", "timestamp with time zone"),
    ("bigint", "bigint"),
];

/// The columns `SCHEMA_DDL` declares for `notifications.messages`, each with the
/// `information_schema` `data_type` of its declared type, read from [`MESSAGE_COLUMNS`]:
/// `CREATE TABLE IF NOT EXISTS` keeps an older table as it is, so every declared column is
/// required of an existing one and a column added to the DDL needs no second list.
pub(crate) fn message_columns() -> anyhow::Result<Vec<(&'static str, &'static str)>> {
    const TABLE_CONSTRAINTS: [&str; 6] = ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN", "EXCLUDE"];
    let list = MESSAGE_COLUMNS;
    let mut columns = Vec::new();
    let mut entry = 0;
    let mut depth = 0usize;
    for (at, ch) in list.char_indices().chain(std::iter::once((list.len(), ','))) {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| anyhow::anyhow!("MESSAGE_COLUMNS has an unbalanced `)`"))?;
            }
            ',' if depth == 0 => {
                let mut words = list[entry..at].split_whitespace();
                let name = words.next().unwrap_or("");
                let table_constraint = TABLE_CONSTRAINTS.iter().any(|kw| name.eq_ignore_ascii_case(kw));
                if !name.is_empty() && !table_constraint {
                    let word = words.next().unwrap_or("");
                    let (_, data_type) = DATA_TYPES
                        .iter()
                        .find(|(ddl, _)| word.eq_ignore_ascii_case(ddl))
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "SCHEMA_DDL declares notifications.messages.{name} as \
                                 `{word}`, which DATA_TYPES does not map"
                            )
                        })?;
                    columns.push((name, *data_type));
                }
                entry = at + 1;
            }
            _ => {}
        }
    }
    Ok(columns)
}

/// Refuses an existing `{schema}.messages` without one of [`message_columns`], or with one
/// whose `data_type` differs from the declared one; an absent table passes. The remedy is a
/// wipe, never an `ALTER`.
async fn refuse_stale_messages(pool: &sqlx::PgPool, schema: &str) -> anyhow::Result<()> {
    let columns = message_columns()?;
    let (names, types): (Vec<&str>, Vec<&str>) = columns.iter().copied().unzip();
    let stale: Option<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT d.name, d.data_type, c.data_type::text \
           FROM unnest($2::text[], $3::text[]) AS d(name, data_type) \
           LEFT JOIN information_schema.columns c \
             ON c.table_schema = $1 AND c.table_name = 'messages' \
            AND c.column_name = d.name \
          WHERE EXISTS (SELECT 1 FROM information_schema.tables \
                         WHERE table_schema = $1 AND table_name = 'messages') \
            AND c.data_type::text IS DISTINCT FROM d.data_type \
          LIMIT 1",
    )
    .bind(schema)
    .bind(&names[..])
    .bind(&types[..])
    .fetch_optional(pool)
    .await?;
    match stale {
        None => Ok(()),
        Some((column, _, None)) => anyhow::bail!(
            "notifications: {schema}.messages has no {column} column. \
             Remedy: DROP SCHEMA {schema} CASCADE; and reboot."
        ),
        Some((column, declared, Some(found))) => anyhow::bail!(
            "notifications: {schema}.messages.{column} is {found}, SCHEMA_DDL declares \
             {declared}. Remedy: DROP SCHEMA {schema} CASCADE; and reboot."
        ),
    }
}
