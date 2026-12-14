//! The one writer of `lorehub.events`: each `lorehub.*` event lorehub emits is also a row of that table,
//! written in the transaction that emits it, so the admin pages read the history from lorehub's own
//! schema. `record` is the only place that emits; a test fails on an emit anywhere else in
//! `src` (`tests/event_log.rs`).
//!
//! The table has no foreign key to `lorehub.repositories`: an unregister deletes the row and emits in
//! one transaction, and a cascade would delete its own event.

use bus::{AnyTx, Bus, EventType};
use serde::Serialize;
use sqlx::PgConnection;

use crate::store::RepositoryId;

/// What `lorehub.events` keeps of an event besides its topic and payload.
pub(crate) struct Row<'a> {
    pub(crate) repository: &'a RepositoryId,
    /// The branch's 16-byte id; `None` for an event on the whole repository.
    pub(crate) branch: Option<&'a [u8]>,
    /// Who did it, when the event names someone.
    pub(crate) actor: Option<&'a str>,
}

/// Writes `row` with `event` as its summary and emits `event` on `topic`, both on `conn`, so
/// they commit or roll back together.
pub(crate) async fn record<T: Serialize>(
    conn: &mut PgConnection,
    bus: &Bus,
    topic: &EventType<T>,
    event: &T,
    row: Row<'_>,
) -> anyhow::Result<()> {
    let summary = serde_json::to_string(event).map_err(|e| anyhow::anyhow!("lorehub: {e}"))?;
    sqlx::query(
        "INSERT INTO lorehub.events (repository, topic, branch, actor, summary) VALUES ($1, $2, $3, $4, $5::jsonb)",
    )
    .bind(&row.repository[..])
    .bind(topic.topic())
    .bind(row.branch)
    .bind(row.actor)
    .bind(summary)
    .execute(&mut *conn)
    .await
    .map_err(|e| anyhow::anyhow!("lorehub: lorehub.events: {e}"))?;
    bus.emit_tx(AnyTx::new(&mut *conn), topic, event)
        .await
        .map_err(|e| anyhow::anyhow!("lorehub: {e}"))
}
