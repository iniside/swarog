//! A reviewer's verdict on a merge request.

use opsapi::Error;
use reviewapi::{
    Reviewer, MAX_BODY_BYTES, REVIEWER_APPROVED, REVIEWER_CHANGES_REQUESTED, TIMELINE_REVIEWED, VERDICT_APPROVE,
    VERDICT_REQUEST_CHANGES,
};

use crate::checks::{
    check_provenance, check_revision, check_text, merge_request_id as merge_request_id_of, HEAD_MOVED, NOT_REVIEWER,
};
use crate::internal;
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store::{NewComment, ReviewerVerdict};
use crate::webhook_source;

impl Service {
    /// `User::review`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_verdict(
        &self,
        caller: String,
        merge_request_id: String,
        verdict: String,
        body: String,
        head: String,
        model: String,
        agent_type: String,
    ) -> Result<Reviewer, Error> {
        let id = merge_request_id_of(&merge_request_id)?;
        let state = match verdict.as_str() {
            VERDICT_APPROVE => REVIEWER_APPROVED,
            VERDICT_REQUEST_CHANGES => REVIEWER_CHANGES_REQUESTED,
            _ => return Err(Error::invalid("verdict must be approve or request_changes")),
        };
        check_text("body", &body, MAX_BODY_BYTES, false)?;
        check_provenance(&model, &agent_type)?;
        if !head.is_empty() {
            check_revision(&head)?;
        }
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        if merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::invalid("the author cannot review their own merge request"));
        }
        if !self.may_review(&caller, &merge_request.repository).await? {
            return Err(Error::forbidden(NOT_REVIEWER));
        }
        let actor_handle = self.handle_of(&caller).await?;
        let mentioned_ids = self.resolve_mentions(&caller, &merge_request.repository, &body).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let verdict_entry = ReviewerVerdict {
            merge_request_id: &id,
            user_id: &caller,
            handle: &actor_handle,
            state,
            head: &head,
            verdict_comment: &body,
        };
        // The timeline row and its provenance go first: the reviewer row read back joins them. A
        // moved head rolls both back with the transaction.
        let reviewed_event_id = self
            .store
            .insert_timeline_tx(&mut tx, &id, TIMELINE_REVIEWED, Some(&caller), &actor_handle, &verdict)
            .await
            .map_err(internal)?;
        self.store
            .insert_verdict_provenance_tx(&mut tx, &reviewed_event_id, &model, &agent_type)
            .await
            .map_err(internal)?;
        let reviewer = self
            .store
            .set_reviewer_state_tx(&mut tx, &verdict_entry)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::conflict(HEAD_MOVED))?;
        let comment_id = if body.is_empty() {
            String::new()
        } else {
            let new = NewComment {
                merge_request_id: &id,
                author_id: &caller,
                author_handle: &actor_handle,
                body: &body,
                file: "",
                line: 0,
                side: "",
                revision: "",
                thread_root: None,
            };
            let comment_id = self.store.insert_comment_tx(&mut tx, &new).await.map_err(internal)?.id;
            self.store
                .insert_comment_provenance_tx(&mut tx, &comment_id, &model, &agent_type)
                .await
                .map_err(internal)?;
            comment_id
        };
        let event = reviewevents::Reviewed {
            merge_request_id: id,
            repository: merge_request.repository,
            number: merge_request.number,
            title: merge_request.title,
            author_id: merge_request.author_id,
            actor_id: caller,
            actor_handle,
            verdict,
            body,
            comment_id,
            mentioned_ids,
        };
        webhook_source::emit(&self.bus, &mut tx, &reviewevents::REVIEWED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(reviewer)
    }
}
