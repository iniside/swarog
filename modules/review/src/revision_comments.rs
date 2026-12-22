//! Comments on a revision outside a merge request.

use opsapi::Error;
use reviewapi::{RevisionComment, RevisionCommentPage};

use crate::checks::{
    check_comment_placement, check_lore_id, check_revision, check_revision_comments_limit, decode_cursor,
    revision_comment_id, NO_REPOSITORY,
};
use crate::internal;
use crate::revision_comments_store::NewRevisionComment;
use crate::service::Service;

impl Service {
    pub(crate) async fn revision_comment_page(
        &self,
        caller: &str,
        repository: &str,
        revision: &str,
        cursor: &str,
        limit: i64,
    ) -> Result<RevisionCommentPage, Error> {
        check_lore_id("repository", repository)?;
        check_revision(revision)?;
        let after = decode_cursor(cursor)?;
        let limit = check_revision_comments_limit(limit)?;
        if !self.may_read(caller, repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        self.store
            .list_revision_comments(repository, revision, after.as_ref(), limit)
            .await
            .map_err(internal)
    }

    /// Checks and stores `new`, whose `author_handle` is filled here.
    pub(crate) async fn add_revision_comment(&self, new: NewRevisionComment<'_>) -> Result<RevisionComment, Error> {
        let (repository, revision, author) = (new.repository, new.revision, new.author_id);
        check_lore_id("repository", repository)?;
        check_revision(revision)?;
        check_comment_placement(new.body, new.file, new.line, new.side)?;
        let thread_root = new
            .thread_root
            .map(|root| revision_comment_id("thread_root", root))
            .transpose()?;
        let generation = self
            .store
            .registration_generation(&self.store.pool, repository)
            .await
            .map_err(internal)?;
        if !self.may_read(author, repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        let author_handle = self.handle_of(author).await?;

        let mut tx = self.begin_open(repository, author, &[], generation).await?;
        if let Some(root) = &thread_root {
            self.store
                .check_revision_thread_root_tx(&mut tx, repository, revision, root)
                .await?;
        }
        let new = NewRevisionComment {
            author_handle: &author_handle,
            thread_root: thread_root.as_deref(),
            ..new
        };
        let comment = self
            .store
            .insert_revision_comment_tx(&mut tx, &new)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(comment)
    }
}
