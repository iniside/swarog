//! The statements of `askOwners` beside those it shares with the merge gate.

use reviewapi::REVIEWER_REQUESTED;
use sqlx::PgConnection;

use crate::store::Store;

impl Store {
    /// The merge request's `(source_head, override_head)`; the caller holds its row lock.
    pub(crate) async fn gate_heads_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
    ) -> Result<(String, String), sqlx::Error> {
        sqlx::query_as("SELECT source_head, override_head FROM review.merge_requests WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(conn)
            .await
    }

    /// Adds `reviewers` (`(user_id, handle)`, none of them one yet) after the present ones, which stay as they are.
    pub(crate) async fn append_reviewers_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        reviewers: &[(String, String)],
    ) -> Result<(), sqlx::Error> {
        let (ids, handles): (Vec<String>, Vec<String>) = reviewers.iter().cloned().unzip();
        sqlx::query(
            "INSERT INTO review.reviewers (merge_request_id, user_id, handle, state, ord) \
             SELECT $1::uuid, r.user_id, r.handle, $4, \
                    r.ord::int4 + (SELECT coalesce(max(ord), 0) FROM review.reviewers WHERE merge_request_id = $1::uuid) \
             FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS r(user_id, handle, ord)",
        )
        .bind(merge_request_id)
        .bind(&ids)
        .bind(&handles)
        .bind(REVIEWER_REQUESTED)
        .execute(conn)
        .await?;
        Ok(())
    }
}
