//! The author's override of the review at one head.

use opsapi::Error;
use reviewapi::{ReviewComment, MAX_OVERRIDE_REASON_BYTES, TIMELINE_OVERRIDDEN};

use crate::checks::{
    check_revision, check_text, merge_request_id, NOT_AUTHOR, NOT_WRITER, OVERRIDE_COMMENT_PREFIX, OVERRIDE_HEAD_MOVED,
    OVERRIDE_NOT_ALLOWED, OVERRIDE_OF_DRAFT,
};
use crate::internal;
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store::NewComment;
use crate::webhook_source;

impl Service {
    /// The rules are read under the repository's lock, which `set_rules` takes too, and the head
    /// is compared in the write, after the row lock a push's update waits on.
    pub(crate) async fn override_at_head(
        &self,
        caller: String,
        merge_request_id: &str,
        head: &str,
        reason: &str,
    ) -> Result<ReviewComment, Error> {
        let id = self::merge_request_id(merge_request_id)?;
        check_revision(head)?;
        check_text("reason", reason, MAX_OVERRIDE_REASON_BYTES, true)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        if !self.may_write(&caller, &merge_request.repository).await? {
            return Err(Error::forbidden(NOT_WRITER));
        }
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        if !self
            .store
            .rules_tx(&mut tx, &merge_request.repository)
            .await
            .map_err(internal)?
            .override_allowed
        {
            return Err(Error::forbidden(OVERRIDE_NOT_ALLOWED));
        }
        let (draft, reviewer_ids) = self
            .store
            .draft_and_reviewer_ids_tx(&mut tx, &id)
            .await
            .map_err(internal)?;
        if draft != 0 {
            return Err(Error::invalid(OVERRIDE_OF_DRAFT));
        }
        if !self
            .store
            .set_override_tx(&mut tx, &id, head, &caller, reason)
            .await
            .map_err(internal)?
        {
            return Err(Error::conflict(OVERRIDE_HEAD_MOVED));
        }
        self.store
            .insert_timeline_tx(&mut tx, &id, TIMELINE_OVERRIDDEN, Some(&caller), &actor_handle, head)
            .await
            .map_err(internal)?;
        let body = format!("{OVERRIDE_COMMENT_PREFIX}{reason}");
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
        let comment = self.store.insert_comment_tx(&mut tx, &new).await.map_err(internal)?;
        let event = reviewevents::Commented {
            merge_request_id: id,
            repository: merge_request.repository,
            number: merge_request.number,
            title: merge_request.title,
            author_id: merge_request.author_id,
            comment_id: comment.id.clone(),
            thread_root: comment.thread_root.clone(),
            actor_id: caller,
            actor_handle,
            body: comment.body.clone(),
            file: comment.file.clone(),
            line: comment.line,
            revision: comment.revision.clone(),
            draft,
            reviewer_ids,
            mentioned_ids: Vec::new(),
            side: comment.side.clone(),
        };
        webhook_source::emit(&self.bus, &mut tx, &reviewevents::COMMENTED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(comment)
    }
}
