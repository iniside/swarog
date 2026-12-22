//! Draft comments: written on a merge request, read by their author alone and sent by nothing here.

use opsapi::Error;
use reviewapi::{DraftComment, MAX_BODY_BYTES, MAX_DRAFT_COMMENTS};

use crate::checks::{
    check_comment, check_text, draft_id as draft_id_of, merge_request_id as merge_request_id_of, DRAFTS_FULL, NO_DRAFT,
};
use crate::internal;
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store_drafts::NewDraft;

impl Service {
    /// `User::save_draft`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn store_draft(
        &self,
        caller: String,
        merge_request_id: String,
        draft_id: String,
        body: String,
        file: String,
        line: i64,
        side: String,
        revision: String,
        thread_root: String,
    ) -> Result<DraftComment, Error> {
        let id = merge_request_id_of(&merge_request_id)?;
        if !draft_id.is_empty() {
            return self.edit_draft(&caller, &id, &draft_id, &body).await;
        }
        let thread_root = check_comment(&body, &file, line, &side, &revision, &thread_root)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        // Every draft write holds the author's lock, so two saves cannot both pass the cap.
        let kept = self
            .store
            .count_drafts_tx(&mut tx, &id, &caller)
            .await
            .map_err(internal)?;
        if kept >= MAX_DRAFT_COMMENTS as i64 {
            return Err(Error::conflict(DRAFTS_FULL));
        }
        if let Some(root) = &thread_root {
            self.check_thread_root(&mut tx, &id, root).await?;
        }
        let new = NewDraft {
            merge_request_id: &id,
            author_id: &caller,
            body: &body,
            file: &file,
            line,
            side: &side,
            revision: &revision,
            thread_root: thread_root.as_deref(),
        };
        let draft = self.store.insert_draft_tx(&mut tx, &new).await.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(draft)
    }

    async fn edit_draft(&self, caller: &str, id: &str, draft_id: &str, body: &str) -> Result<DraftComment, Error> {
        let draft_id = draft_id_of(draft_id)?;
        check_text("body", body, MAX_BODY_BYTES, true)?;
        let merge_request = self.readable(Reader::User(caller), id).await?;
        let mut tx = self.begin_write(&merge_request, Some(caller), &[]).await?;
        let draft = self
            .store
            .edit_draft_tx(&mut tx, id, caller, &draft_id, body)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found(NO_DRAFT))?;
        tx.commit().await.map_err(internal)?;
        Ok(draft)
    }

    /// `User::delete_draft`, in every state of the merge request.
    pub(crate) async fn drop_draft(
        &self,
        caller: String,
        merge_request_id: String,
        draft_id: String,
    ) -> Result<(), Error> {
        let id = merge_request_id_of(&merge_request_id)?;
        let draft_id = draft_id_of(&draft_id)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        let (mut tx, _) = self.begin_any(&merge_request, Some(&caller), &[]).await?;
        let taken = self
            .store
            .take_drafts_tx(&mut tx, &id, &caller, &[draft_id])
            .await
            .map_err(internal)?;
        if taken.is_empty() {
            return Err(Error::not_found(NO_DRAFT));
        }
        tx.commit().await.map_err(internal)
    }

    /// `User::drafts`.
    pub(crate) async fn own_drafts(
        &self,
        caller: String,
        merge_request_id: String,
    ) -> Result<Vec<DraftComment>, Error> {
        let id = merge_request_id_of(&merge_request_id)?;
        self.readable(Reader::User(&caller), &id).await?;
        self.store.drafts(&id, &caller).await.map_err(internal)
    }
}
