//! The model and agent type that wrote a verdict or a comment, in `review.verdict_provenance`
//! and `review.comment_provenance`; written in the transaction of the row they describe.

use sqlx::PgConnection;

use crate::store::Store;

impl Store {
    /// Records the provenance of the `reviewed` timeline row `timeline_event_id`; no row when
    /// both values are empty.
    pub(crate) async fn insert_verdict_provenance_tx(
        &self,
        conn: &mut PgConnection,
        timeline_event_id: &str,
        model: &str,
        agent_type: &str,
    ) -> Result<(), sqlx::Error> {
        if model.is_empty() && agent_type.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO review.verdict_provenance (timeline_event_id, model, agent_type) VALUES ($1::uuid, $2, $3)",
        )
        .bind(timeline_event_id)
        .bind(model)
        .bind(agent_type)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Records the provenance of the comment `comment_id`; no row when both values are empty.
    pub(crate) async fn insert_comment_provenance_tx(
        &self,
        conn: &mut PgConnection,
        comment_id: &str,
        model: &str,
        agent_type: &str,
    ) -> Result<(), sqlx::Error> {
        if model.is_empty() && agent_type.is_empty() {
            return Ok(());
        }
        sqlx::query("INSERT INTO review.comment_provenance (comment_id, model, agent_type) VALUES ($1::uuid, $2, $3)")
            .bind(comment_id)
            .bind(model)
            .bind(agent_type)
            .execute(conn)
            .await?;
        Ok(())
    }
}
