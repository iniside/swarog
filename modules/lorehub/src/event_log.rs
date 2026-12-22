//! The one writer of `lorehub.events`: each `lorehub.*` event lorehub emits is also a row of that table,
//! written in the transaction that emits it, so the admin pages read the history from lorehub's own
//! schema, and the webhook the event sends (`webhook_source.rs`) is requested in that transaction
//! too. `record` is the only place that emits besides the webhooks source declaration and the watch notices
//! (`watch_notices.rs`); a test fails
//! on an emit anywhere else in `src` (`tests/event_log.rs`).
//!
//! The table has no foreign key to `lorehub.repositories`: an unregister deletes the row and emits in
//! one transaction, and a cascade would delete its own event.

use bus::{AnyTx, Bus, EventType};
use serde::Serialize;
use sqlx::PgConnection;

use crate::store::RepositoryId;
use crate::webhook_source::{Fact, Names};

/// What `lorehub.events` keeps of an event besides its topic and payload.
pub(crate) struct Row<'a> {
    pub(crate) repository: &'a RepositoryId,
    /// The branch's 16-byte id; `None` for an event on the whole repository.
    pub(crate) branch: Option<&'a [u8]>,
    /// Who did it, when the event names someone.
    pub(crate) actor: Option<&'a str>,
}

/// Writes `row` with `event` as its summary, emits `event` on `topic` and requests its webhook,
/// timestamped with the row's `at`, all on `conn`, so they commit or roll back together.
pub(crate) async fn record<T: Serialize + Fact>(
    conn: &mut PgConnection,
    bus: &Bus,
    topic: &EventType<T>,
    event: &T,
    row: Row<'_>,
) -> anyhow::Result<()> {
    let summary = serde_json::to_string(event).map_err(|e| anyhow::anyhow!("lorehub: {e}"))?;
    let at: String = sqlx::query_scalar(
        r#"INSERT INTO lorehub.events (repository, topic, branch, actor, summary) VALUES ($1, $2, $3, $4, $5::jsonb)
           RETURNING to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#,
    )
    .bind(&row.repository[..])
    .bind(topic.topic())
    .bind(row.branch)
    .bind(row.actor)
    .bind(summary)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| anyhow::anyhow!("lorehub: lorehub.events: {e}"))?;
    bus.emit_tx(AnyTx::new(&mut *conn), topic, event)
        .await
        .map_err(|e| anyhow::anyhow!("lorehub: {e}"))?;
    let (repository, branch): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT (SELECT name FROM lorehub.repositories WHERE id = $1),
                (SELECT name FROM lorehub.branch_heads WHERE repository = $1 AND branch = $2)",
    )
    .bind(&row.repository[..])
    .bind(row.branch)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| anyhow::anyhow!("lorehub: webhook names: {e}"))?;
    let names = Names {
        repository: repository.unwrap_or_default(),
        branch: branch.unwrap_or_default(),
    };
    let Some(public) = event.public(names)? else {
        return Ok(());
    };
    bus.emit_tx(
        AnyTx::new(&mut *conn),
        &webhooksevents::DISPATCH_REQUESTED,
        &public.dispatch(at),
    )
    .await
    .map_err(|e| anyhow::anyhow!("lorehub: {e}"))
}
