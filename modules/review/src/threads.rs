//! Comments and the threads they start. A new thread needs an open merge request; a reply and a resolve are taken
//! in every state, so a thread left open at the merge can still be ended.

use opsapi::Error;
use reviewapi::{ReviewComment, TIMELINE_RESOLVED};

use crate::checks::{
    check_comment_placement, check_provenance, check_revision, comment_id as comment_id_of,
    merge_request_id as merge_request_id_of, NOT_WRITER,
};
use crate::internal;
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store::NewComment;
use crate::webhook_source;

impl Service {
    /// `User::comment`; a reply goes into a thread of a closed or merged request too.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn add_comment(
        &self,
        caller: String,
        merge_request_id: String,
        body: String,
        file: String,
        line: i64,
        side: String,
        revision: String,
        thread_root: String,
        model: String,
        agent_type: String,
    ) -> Result<ReviewComment, Error> {
        let id = merge_request_id_of(&merge_request_id)?;
        check_comment_placement(&body, &file, line, &side)?;
        check_provenance(&model, &agent_type)?;
        if !revision.is_empty() {
            check_revision(&revision)?;
        }
        let thread_root = if thread_root.is_empty() {
            None
        } else {
            Some(comment_id_of("thread_root", &thread_root)?)
        };
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        let actor_handle = self.handle_of(&caller).await?;
        let mentioned_ids = self.resolve_mentions(&caller, &merge_request.repository, &body).await?;

        let mut tx = match &thread_root {
            Some(_) => self.begin_any(&merge_request, Some(&caller), &[]).await?.0,
            None => self.begin_write(&merge_request, Some(&caller), &[]).await?,
        };
        let (draft, reviewer_ids) = self
            .store
            .draft_and_reviewer_ids_tx(&mut tx, &id)
            .await
            .map_err(internal)?;
        if let Some(root) = &thread_root {
            self.check_thread_root(&mut tx, &id, root).await?;
        }
        let new = NewComment {
            merge_request_id: &id,
            author_id: &caller,
            author_handle: &actor_handle,
            body: &body,
            file: &file,
            line,
            side: &side,
            revision: &revision,
            thread_root: thread_root.as_deref(),
        };
        let mut comment = self.store.insert_comment_tx(&mut tx, &new).await.map_err(internal)?;
        self.store
            .insert_comment_provenance_tx(&mut tx, &comment.id, &model, &agent_type)
            .await
            .map_err(internal)?;
        // What the provenance row just written holds (none when both are empty).
        comment.model = model;
        comment.agent_type = agent_type;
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
            mentioned_ids,
            side: comment.side.clone(),
        };
        webhook_source::emit(&self.bus, &mut tx, &reviewevents::COMMENTED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(comment)
    }

    /// `User::resolve`, in every state of the merge request.
    pub(crate) async fn resolve_thread(
        &self,
        caller: String,
        merge_request_id: String,
        comment_id: String,
    ) -> Result<(), Error> {
        let id = merge_request_id_of(&merge_request_id)?;
        let comment_id = comment_id_of("comment_id", &comment_id)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        let author_or_writer = self.author_or_writer(&caller, &merge_request).await?;
        let actor_handle = self.handle_of(&caller).await?;
        let (mut tx, _) = self.begin_any(&merge_request, Some(&caller), &[]).await?;
        let comment_author = self.check_thread_root(&mut tx, &id, &comment_id).await?;
        if !author_or_writer && !comment_author.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_WRITER));
        }
        if let Some(file) = self
            .store
            .resolve_tx(&mut tx, &comment_id, &caller, &actor_handle)
            .await
            .map_err(internal)?
        {
            let detail = if file.is_empty() {
                comment_id.as_str()
            } else {
                file.as_str()
            };
            self.store
                .insert_timeline_tx(&mut tx, &id, TIMELINE_RESOLVED, Some(&caller), &actor_handle, detail)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(())
    }
}
