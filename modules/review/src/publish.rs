//! A comment written in a write's transaction, with who declared to have written it and its `review.commented`.

use opsapi::Error;
use reviewapi::{MergeRequest, ReviewComment};
use sqlx::PgConnection;

use crate::internal;
use crate::service::Service;
use crate::store::NewComment;
use crate::webhook_source;

/// The model and agent type a caller declared, each empty when it declared none.
#[derive(Clone, Copy, Default)]
pub(crate) struct Provenance<'a> {
    pub(crate) model: &'a str,
    pub(crate) agent_type: &'a str,
}

/// What `review.commented` says besides the comment. `draft` and `reviewer_ids` are read under the merge
/// request's row lock; `review_id` is empty for a comment sent alone.
pub(crate) struct Announced<'a> {
    pub(crate) merge_request: &'a MergeRequest,
    pub(crate) draft: i64,
    pub(crate) reviewer_ids: &'a [String],
    pub(crate) mentioned_ids: Vec<String>,
    pub(crate) review_id: &'a str,
}

impl Service {
    pub(crate) async fn write_comment(
        &self,
        conn: &mut PgConnection,
        new: &NewComment<'_>,
        provenance: Provenance<'_>,
    ) -> Result<ReviewComment, Error> {
        let mut comment = self.store.insert_comment_tx(conn, new).await.map_err(internal)?;
        self.store
            .insert_comment_provenance_tx(conn, &comment.id, provenance.model, provenance.agent_type)
            .await
            .map_err(internal)?;
        // What the provenance row just written holds (none when both are empty).
        comment.model = provenance.model.to_string();
        comment.agent_type = provenance.agent_type.to_string();
        Ok(comment)
    }

    /// [`Service::write_comment`] and its `review.commented`.
    pub(crate) async fn publish_comment(
        &self,
        conn: &mut PgConnection,
        new: &NewComment<'_>,
        provenance: Provenance<'_>,
        announced: Announced<'_>,
    ) -> Result<ReviewComment, Error> {
        let comment = self.write_comment(conn, new, provenance).await?;
        let merge_request = announced.merge_request;
        let event = reviewevents::Commented {
            merge_request_id: merge_request.id.clone(),
            repository: merge_request.repository.clone(),
            number: merge_request.number,
            title: merge_request.title.clone(),
            author_id: merge_request.author_id.clone(),
            comment_id: comment.id.clone(),
            thread_root: comment.thread_root.clone(),
            actor_id: new.author_id.to_string(),
            actor_handle: new.author_handle.to_string(),
            body: comment.body.clone(),
            file: comment.file.clone(),
            line: comment.line,
            revision: comment.revision.clone(),
            draft: announced.draft,
            reviewer_ids: announced.reviewer_ids.to_vec(),
            mentioned_ids: announced.mentioned_ids,
            side: comment.side.clone(),
            review_id: announced.review_id.to_string(),
        };
        webhook_source::emit(&self.bus, conn, &reviewevents::COMMENTED, &event)
            .await
            .map_err(internal)?;
        Ok(comment)
    }
}
