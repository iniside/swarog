//! The one read of a comment whose suggestion is applied.

use reviewapi::ReviewComment;

use crate::store::{comment, Store, COMMENT_COLUMNS};

impl Store {
    /// The comment `id` of this merge request, without its provenance.
    pub(crate) async fn comment_of(
        &self,
        merge_request_id: &str,
        id: &str,
    ) -> Result<Option<ReviewComment>, sqlx::Error> {
        let sql = format!(
            "SELECT {}, '' AS model, '' AS agent_type FROM review.comments \
             WHERE id = $1::uuid AND merge_request_id = $2::uuid",
            *COMMENT_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(merge_request_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(comment).transpose()
    }
}
