use std::sync::LazyLock;

use reviewapi::{MergeRequest, TimelineEvent, TIMELINE_MERGED, TIMELINE_PUSHED, TIMELINE_REVIEWED};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

use crate::store::{at_micros, rfc3339, Position, Store, MICROS};

/// A `review.timeline_events` row left-joined with `vp`, its `review.verdict_provenance` row.
static TIMELINE_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "id::text AS id, kind, coalesce(actor_id, '') AS actor_id, actor_handle, detail, \
         {} AS created_at, {MICROS}, coalesce(vp.model, '') AS model, coalesce(vp.agent_type, '') AS agent_type",
        rfc3339("created_at"),
    )
});

fn timeline_event(row: &PgRow) -> Result<TimelineEvent, sqlx::Error> {
    Ok(TimelineEvent {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        actor_id: row.try_get("actor_id")?,
        actor_handle: row.try_get("actor_handle")?,
        detail: row.try_get("detail")?,
        created_at: row.try_get("created_at")?,
        model: row.try_get("model")?,
        agent_type: row.try_get("agent_type")?,
    })
}

impl Store {
    pub(crate) async fn insert_timeline_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        kind: &str,
        actor_id: Option<&str>,
        actor_handle: &str,
        detail: &str,
    ) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO review.timeline_events (id, merge_request_id, kind, actor_id, actor_handle, detail) \
             VALUES (gen_random_uuid(), $1::uuid, $2, $3, $4, $5) RETURNING id::text",
        )
        .bind(merge_request_id)
        .bind(kind)
        .bind(actor_id)
        .bind(actor_handle)
        .bind(detail)
        .fetch_one(conn)
        .await
    }

    pub(crate) async fn insert_timeline_pushed_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_ids: &[&str],
        actor_id: Option<&str>,
        head: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.timeline_events (id, merge_request_id, kind, actor_id, actor_handle, detail) \
             SELECT gen_random_uuid(), id, $2, $3, '', $4 FROM unnest($1::uuid[]) AS id",
        )
        .bind(merge_request_ids)
        .bind(TIMELINE_PUSHED)
        .bind(actor_id)
        .bind(head)
        .execute(conn)
        .await?;
        Ok(())
    }

    pub(crate) async fn insert_timeline_merged_tx(
        &self,
        conn: &mut PgConnection,
        marked: &[MergeRequest],
        actor_id: Option<&str>,
        actor_handle: &str,
    ) -> Result<(), sqlx::Error> {
        let (ids, revs): (Vec<&str>, Vec<&str>) = marked
            .iter()
            .map(|mr| (mr.id.as_str(), mr.merge_revision.as_str()))
            .unzip();
        sqlx::query(
            "INSERT INTO review.timeline_events (id, merge_request_id, kind, actor_id, actor_handle, detail) \
             SELECT gen_random_uuid(), m.id, $2, $3, $4, m.rev \
             FROM unnest($1::uuid[], $5::text[]) AS m(id, rev)",
        )
        .bind(&ids)
        .bind(TIMELINE_MERGED)
        .bind(actor_id)
        .bind(actor_handle)
        .bind(&revs)
        .execute(conn)
        .await?;
        Ok(())
    }

    pub(crate) async fn list_timeline(
        &self,
        merge_request_id: &str,
        after: Option<&Position>,
        limit: i64,
    ) -> Result<Vec<(TimelineEvent, Position)>, sqlx::Error> {
        let sql = format!(
            "SELECT {} FROM review.timeline_events \
             LEFT JOIN review.verdict_provenance vp ON vp.timeline_event_id = review.timeline_events.id \
               AND review.timeline_events.kind = '{TIMELINE_REVIEWED}' \
             WHERE merge_request_id = $1::uuid \
               AND ($2::int8 IS NULL OR (created_at, id) > ({}, $3::uuid)) \
             ORDER BY created_at, id LIMIT $4",
            *TIMELINE_COLUMNS,
            at_micros(2),
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(merge_request_id)
            .bind(after.map(|p| p.0))
            .bind(after.map(|p| p.1.as_str()))
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                let item = timeline_event(row)?;
                let micros: i64 = row.try_get("micros")?;
                let id = item.id.clone();
                Ok((item, (micros, id)))
            })
            .collect()
    }
}
