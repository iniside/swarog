use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use accountsapi::{Agents, Directory};
use async_trait::async_trait;
use authzapi::AuthzQuery;
use bus::{AnyTx, Bus};
use lorehubapi::Revisions;
use opsapi::{Error, Identity};
use reviewapi::{
    MergeRequest, MergeRequestPage, MergeRequestView, MergeRevisionRef, RepositoryCount, RepositoryRules,
    ReviewActivityPage, ReviewComment, Reviewer, RevisionComment, RevisionCommentPage, TimelinePage, User,
    ViewedFilePage, MAX_BODY_BYTES, MAX_COUNTED_REPOSITORIES, MAX_FILE_BYTES, MAX_OVERRIDE_REASON_BYTES,
    MAX_VIEWED_FILES, REVIEWER_APPROVED, REVIEWER_CHANGES_REQUESTED, STATE_CLOSED, TIMELINE_CLOSED, TIMELINE_EDITED,
    TIMELINE_OVERRIDDEN, TIMELINE_READY, TIMELINE_REOPENED, TIMELINE_RESOLVED, TIMELINE_REVIEWED, TIMELINE_REVIEWERS,
    VERDICT_APPROVE, VERDICT_REQUEST_CHANGES,
};
use sqlx::PgPool;

use crate::checks::{
    check_comment_placement, check_create_bounds, check_lore_id, check_merge_revisions, check_provenance,
    check_reviewer_handles, check_revision, check_revision_comments_limit, check_text, check_title_description,
    comment_id, decode_cursor, decode_file_cursor, encode_file_cursor, merge_request_id, resolve_limit,
    revision_comment_id, HEAD_MOVED, NOT_AUTHOR, NOT_A_DRAFT, NOT_REVIEWER, NOT_WRITER, NO_REPOSITORY, OPEN_EXISTS,
    OVERRIDE_COMMENT_PREFIX, OVERRIDE_HEAD_MOVED, OVERRIDE_NOT_ALLOWED, OVERRIDE_OF_DRAFT, VIEWED_FULL,
};
use crate::internal;
use crate::public_reads::WithoutUserIds;
use crate::revision_comments_store::NewRevisionComment;
use crate::service_helpers::Reader;
use crate::store::{is_open_pair_violation, NewComment, NewMergeRequest, ReviewerVerdict, Store};

pub struct Service {
    pub(crate) store: Store,
    pub(crate) bus: Arc<Bus>,
    /// Resolved in `init`; in a split process a `remote::Stub` provides each under the same key.
    pub(crate) query: OnceLock<Arc<dyn AuthzQuery>>,
    pub(crate) revisions: OnceLock<Arc<dyn Revisions>>,
    pub(crate) directory: OnceLock<Arc<dyn Directory>>,
    pub(crate) agents: OnceLock<Arc<dyn Agents>>,
}

impl Service {
    pub fn new(pool: PgPool, bus: Arc<Bus>) -> Service {
        Service {
            store: Store { pool },
            bus,
            query: OnceLock::new(),
            revisions: OnceLock::new(),
            directory: OnceLock::new(),
            agents: OnceLock::new(),
        }
    }

    pub(crate) fn query(&self) -> &Arc<dyn AuthzQuery> {
        self.query.get().expect("review.init must resolve authz before any op")
    }

    pub(crate) fn revisions(&self) -> &Arc<dyn Revisions> {
        self.revisions
            .get()
            .expect("review.init must resolve lorehub before any op")
    }

    pub(crate) fn directory(&self) -> &Arc<dyn Directory> {
        self.directory
            .get()
            .expect("review.init must resolve the accounts directory before any op")
    }

    pub(crate) fn agents(&self) -> &Arc<dyn Agents> {
        self.agents
            .get()
            .expect("review.init must resolve accounts' agents before any op")
    }
}

#[async_trait]
impl User for Service {
    async fn list(
        &self,
        identity: Identity,
        repository: String,
        state: String,
        author_id: String,
        reviewer_id: String,
        cursor: String,
        limit: i64,
        with_review_state: bool,
    ) -> Result<MergeRequestPage, Error> {
        let caller = Self::caller(&identity)?;
        self.list_as(
            Reader::User(&caller),
            repository,
            state,
            author_id,
            reviewer_id,
            cursor,
            limit,
            with_review_state,
        )
        .await
    }

    async fn open_counts(&self, identity: Identity, repositories: Vec<String>) -> Result<Vec<RepositoryCount>, Error> {
        let caller = Self::caller(&identity)?;
        if repositories.len() > MAX_COUNTED_REPOSITORIES {
            return Err(Error::invalid(format!(
                "at most {MAX_COUNTED_REPOSITORIES} repositories"
            )));
        }
        repositories
            .iter()
            .try_for_each(|id| check_lore_id("a repository", id))?;
        let mut asked = repositories;
        asked.sort_unstable();
        asked.dedup();
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(readable) = self.readable_repositories(&caller).await? {
            let readable: HashSet<String> = readable.into_iter().collect();
            asked.retain(|id| readable.contains(id));
            if asked.is_empty() {
                return Ok(Vec::new());
            }
        }
        let counted: HashMap<String, i64> = self
            .store
            .open_counts(&asked)
            .await
            .map_err(internal)?
            .into_iter()
            .collect();
        Ok(asked
            .into_iter()
            .map(|repository| {
                let open = counted.get(&repository).copied().unwrap_or(0);
                RepositoryCount { repository, open }
            })
            .collect())
    }

    async fn get(
        &self,
        identity: Identity,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<MergeRequestView, Error> {
        let caller = Self::caller(&identity)?;
        self.get_as(Reader::User(&caller), merge_request_id, cursor, limit)
            .await
    }

    async fn create(
        &self,
        identity: Identity,
        repository: String,
        source_branch: String,
        target_branch: String,
        title: String,
        description: String,
        draft: i64,
        labels: Vec<String>,
        reviewers: Vec<String>,
    ) -> Result<MergeRequest, Error> {
        let caller = Self::caller(&identity)?;
        check_lore_id("repository", &repository)?;
        check_lore_id("source_branch", &source_branch)?;
        check_lore_id("target_branch", &target_branch)?;
        if source_branch == target_branch {
            return Err(Error::invalid("source and target branch must differ"));
        }
        check_create_bounds(&title, &description, draft, &labels, &reviewers)?;
        let generation = self
            .store
            .registration_generation(&self.store.pool, &repository)
            .await
            .map_err(internal)?;
        if !self.may_read(&caller, &repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        if !self.may_write(&caller, &repository).await? {
            return Err(Error::forbidden(NOT_WRITER));
        }
        let reviewers = self.resolve_reviewers(&caller, &repository, &reviewers).await?;
        let author_handle = self.handle_of(&caller).await?;
        let source = self
            .revisions()
            .branch_head(repository.clone(), source_branch.clone())
            .await?;
        let target = self
            .revisions()
            .branch_head(repository.clone(), target_branch.clone())
            .await?;

        let named: Vec<&str> = reviewers.iter().map(|(user_id, _)| user_id.as_str()).collect();
        let mut tx = self.begin_open(&repository, &caller, &named, generation).await?;
        let new = NewMergeRequest {
            repository: &repository,
            source_branch: &source_branch,
            target_branch: &target_branch,
            source_head: &source.head,
            base_head: &target.head,
            title: &title,
            description: &description,
            author_id: &caller,
            author_handle: &author_handle,
            draft: draft == 1,
            labels: &labels,
        };
        let merge_request = self.insert_opened(&mut tx, &new, reviewers).await?;
        tx.commit().await.map_err(internal)?;
        Ok(merge_request)
    }

    async fn ready(&self, identity: Identity, merge_request_id: String) -> Result<MergeRequest, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let Some(ready) = self.store.clear_draft_tx(&mut tx, &id).await.map_err(internal)? else {
            return Err(Error::invalid(NOT_A_DRAFT));
        };
        self.store
            .insert_timeline_tx(&mut tx, &id, TIMELINE_READY, Some(&caller), &actor_handle, "")
            .await
            .map_err(internal)?;
        let reviewers = self.store.reviewers_tx(&mut tx, &id).await.map_err(internal)?;
        let event = reviewevents::Updated {
            merge_request_id: id,
            change: reviewevents::Change::Ready,
            repository: ready.repository.clone(),
            number: ready.number,
            title: ready.title.clone(),
            description: ready.description.clone(),
            author_id: ready.author_id.clone(),
            actor_id: caller,
            actor_handle,
            draft: ready.draft,
            reviewer_ids: reviewers.into_iter().map(|r| r.user_id).collect(),
            added_reviewer_ids: Vec::new(),
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::UPDATED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(ready)
    }

    async fn edit(
        &self,
        identity: Identity,
        merge_request_id: String,
        title: String,
        description: String,
    ) -> Result<MergeRequest, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_title_description(&title, &description)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let (edited, changed) = self
            .store
            .edit_tx(&mut tx, &id, &title, &description)
            .await
            .map_err(internal)?;
        if !changed {
            return Ok(edited);
        }
        self.store
            .insert_timeline_tx(&mut tx, &id, TIMELINE_EDITED, Some(&caller), &actor_handle, "")
            .await
            .map_err(internal)?;
        let reviewers = self.store.reviewers_tx(&mut tx, &id).await.map_err(internal)?;
        let event = reviewevents::Updated {
            merge_request_id: id,
            change: reviewevents::Change::Edited,
            repository: edited.repository.clone(),
            number: edited.number,
            title: edited.title.clone(),
            description: edited.description.clone(),
            author_id: edited.author_id.clone(),
            actor_id: caller,
            actor_handle,
            draft: edited.draft,
            reviewer_ids: reviewers.into_iter().map(|r| r.user_id).collect(),
            added_reviewer_ids: Vec::new(),
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::UPDATED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(edited)
    }

    async fn set_reviewers(
        &self,
        identity: Identity,
        merge_request_id: String,
        reviewers: Vec<String>,
    ) -> Result<Vec<Reviewer>, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_reviewer_handles(&reviewers)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        if !self.may_write(&caller, &merge_request.repository).await? {
            return Err(Error::forbidden(NOT_WRITER));
        }
        let named = self
            .resolve_reviewers(&caller, &merge_request.repository, &reviewers)
            .await?;
        let actor_handle = self.handle_of(&caller).await?;

        let reviewer_ids: Vec<&str> = named.iter().map(|(user_id, _)| user_id.as_str()).collect();
        let mut tx = self.begin_write(&merge_request, Some(&caller), &reviewer_ids).await?;
        let before = self.store.reviewers_tx(&mut tx, &id).await.map_err(internal)?;
        let before_ids: HashSet<&str> = before.iter().map(|r| r.user_id.as_str()).collect();
        let named_ids: HashSet<&str> = named.iter().map(|(user_id, _)| user_id.as_str()).collect();
        if before_ids == named_ids {
            return Ok(before);
        }
        let added_reviewer_ids = named
            .iter()
            .filter(|(user_id, _)| !before_ids.contains(user_id.as_str()))
            .map(|(user_id, _)| user_id.clone())
            .collect();
        let mut detail_parts: Vec<String> = named
            .iter()
            .filter(|(user_id, _)| !before_ids.contains(user_id.as_str()))
            .map(|(_, handle)| format!("+{handle}"))
            .collect();
        for r in &before {
            if !named_ids.contains(r.user_id.as_str()) {
                let label = if r.handle.is_empty() {
                    r.user_id.as_str()
                } else {
                    r.handle.as_str()
                };
                detail_parts.push(format!("-{label}"));
            }
        }
        let detail = detail_parts.join(",");
        self.store
            .replace_reviewers_tx(&mut tx, &id, &named)
            .await
            .map_err(internal)?;
        let updated = self.store.touch_tx(&mut tx, &id).await.map_err(internal)?;
        let after = self.store.reviewers_tx(&mut tx, &id).await.map_err(internal)?;
        self.store
            .insert_timeline_tx(&mut tx, &id, TIMELINE_REVIEWERS, Some(&caller), &actor_handle, &detail)
            .await
            .map_err(internal)?;
        let event = reviewevents::Updated {
            merge_request_id: id,
            change: reviewevents::Change::Reviewers,
            repository: updated.repository,
            number: updated.number,
            title: updated.title,
            description: updated.description,
            author_id: updated.author_id,
            actor_id: caller,
            actor_handle,
            draft: updated.draft,
            reviewer_ids: after.iter().map(|r| r.user_id.clone()).collect(),
            added_reviewer_ids,
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::UPDATED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(after)
    }

    async fn comment(
        &self,
        identity: Identity,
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
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_comment_placement(&body, &file, line, &side)?;
        check_provenance(&model, &agent_type)?;
        if !revision.is_empty() {
            check_revision(&revision)?;
        }
        let thread_root = if thread_root.is_empty() {
            None
        } else {
            Some(comment_id("thread_root", &thread_root)?)
        };
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        let actor_handle = self.handle_of(&caller).await?;
        let mentioned_ids = self.resolve_mentions(&caller, &merge_request.repository, &body).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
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
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::COMMENTED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(comment)
    }

    async fn resolve(&self, identity: Identity, merge_request_id: String, comment_id: String) -> Result<(), Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        let comment_id = self::comment_id("comment_id", &comment_id)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        let author_or_writer = self.author_or_writer(&caller, &merge_request).await?;
        let actor_handle = self.handle_of(&caller).await?;
        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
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

    async fn review(
        &self,
        identity: Identity,
        merge_request_id: String,
        verdict: String,
        body: String,
        head: String,
        model: String,
        agent_type: String,
    ) -> Result<Reviewer, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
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
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::REVIEWED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(reviewer)
    }

    async fn viewed(
        &self,
        identity: Identity,
        merge_request_id: String,
        file: String,
        revision: String,
        viewed: i64,
    ) -> Result<(), Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_text("file", &file, MAX_FILE_BYTES, true)?;
        check_revision(&revision)?;
        if viewed != 0 && viewed != 1 {
            return Err(Error::invalid("viewed must be 0 or 1"));
        }
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        if viewed == 1 {
            let (marked, has_file) = self
                .store
                .viewed_count_tx(&mut tx, &id, &caller, &file)
                .await
                .map_err(internal)?;
            if !has_file && marked >= MAX_VIEWED_FILES as i64 {
                return Err(Error::conflict(VIEWED_FULL));
            }
            self.store
                .mark_viewed_tx(&mut tx, &id, &caller, &file, &revision)
                .await
                .map_err(internal)?;
        } else {
            self.store
                .unmark_viewed_tx(&mut tx, &id, &caller, &file)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    async fn viewed_files(
        &self,
        identity: Identity,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<ViewedFilePage, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        let after = decode_file_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        self.readable(Reader::User(&caller), &id).await?;
        let mut items = self
            .store
            .viewed_files(&id, &caller, after.as_deref(), limit + 1)
            .await
            .map_err(internal)?;
        let more = items.len() as i64 > limit;
        items.truncate(limit as usize);
        let next_cursor = match items.last() {
            Some(last) if more => encode_file_cursor(&last.file),
            _ => String::new(),
        };
        Ok(ViewedFilePage { items, next_cursor })
    }

    async fn close(&self, identity: Identity, merge_request_id: String) -> Result<MergeRequest, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        if !self.author_or_writer(&caller, &merge_request).await? {
            return Err(Error::forbidden(NOT_WRITER));
        }
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let closed = self
            .store
            .close_tx(&mut tx, &id, &caller, &actor_handle)
            .await
            .map_err(internal)?;
        self.store
            .insert_timeline_tx(&mut tx, &id, TIMELINE_CLOSED, Some(&caller), &actor_handle, "")
            .await
            .map_err(internal)?;
        let event = reviewevents::Closed {
            merge_request_id: id,
            repository: closed.repository.clone(),
            number: closed.number,
            title: closed.title.clone(),
            author_id: closed.author_id.clone(),
            actor_id: caller,
            actor_handle,
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::CLOSED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(closed)
    }

    async fn reopen(&self, identity: Identity, merge_request_id: String) -> Result<MergeRequest, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        if !self.author_or_writer(&caller, &merge_request).await? {
            return Err(Error::forbidden(NOT_WRITER));
        }
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_in(&merge_request, STATE_CLOSED, Some(&caller), &[]).await?;
        let reopened = match self.store.reopen_tx(&mut tx, &id).await {
            Ok(mr) => mr,
            Err(e) if is_open_pair_violation(&e) => return Err(Error::conflict(OPEN_EXISTS)),
            Err(e) => return Err(internal(e)),
        };
        // Target pushes while the request was closed were not checked.
        self.store
            .queue_merge_check_tx(
                &mut tx,
                &reopened.repository,
                &reopened.target_branch,
                &reopened.base_head,
                "",
                None,
            )
            .await
            .map_err(internal)?;
        self.store
            .insert_timeline_tx(&mut tx, &id, TIMELINE_REOPENED, Some(&caller), &actor_handle, "")
            .await
            .map_err(internal)?;
        let event = reviewevents::Reopened {
            merge_request_id: id,
            repository: reopened.repository.clone(),
            number: reopened.number,
            title: reopened.title.clone(),
            author_id: reopened.author_id.clone(),
            actor_id: caller,
            actor_handle,
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::REOPENED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(reopened)
    }

    async fn rules(&self, identity: Identity, repository: String) -> Result<RepositoryRules, Error> {
        let caller = Self::caller(&identity)?;
        self.repository_rules(&caller, &repository).await
    }

    async fn set_rules(
        &self,
        identity: Identity,
        repository: String,
        rules: RepositoryRules,
        revision: i64,
    ) -> Result<RepositoryRules, Error> {
        let caller = Self::caller(&identity)?;
        self.set_repository_rules(&caller, &repository, &rules, revision).await
    }

    /// The rules are read under the repository's lock, which `set_rules` takes too, and the head
    /// is compared in the write, after the row lock a push's update waits on.
    async fn override_review(
        &self,
        identity: Identity,
        merge_request_id: String,
        head: String,
        reason: String,
    ) -> Result<ReviewComment, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_revision(&head)?;
        check_text("reason", &reason, MAX_OVERRIDE_REASON_BYTES, true)?;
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
            .set_override_tx(&mut tx, &id, &head, &caller, &reason)
            .await
            .map_err(internal)?
        {
            return Err(Error::conflict(OVERRIDE_HEAD_MOVED));
        }
        self.store
            .insert_timeline_tx(&mut tx, &id, TIMELINE_OVERRIDDEN, Some(&caller), &actor_handle, &head)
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
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::COMMENTED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(comment)
    }

    async fn by_merge_revisions(
        &self,
        identity: Identity,
        repository: String,
        revisions: Vec<String>,
    ) -> Result<Vec<MergeRevisionRef>, Error> {
        let caller = Self::caller(&identity)?;
        check_lore_id("repository", &repository)?;
        check_merge_revisions(&revisions)?;
        if !self.may_read(&caller, &repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        if revisions.is_empty() {
            return Ok(Vec::new());
        }
        self.store
            .by_merge_revisions(&repository, &revisions)
            .await
            .map_err(internal)
    }

    async fn timeline(
        &self,
        identity: Identity,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<TimelinePage, Error> {
        let caller = Self::caller(&identity)?;
        self.timeline_as(Reader::User(&caller), merge_request_id, cursor, limit)
            .await
    }

    async fn activity(&self, identity: Identity, cursor: String, limit: i64) -> Result<ReviewActivityPage, Error> {
        let caller = Self::caller(&identity)?;
        self.activity_for(&caller, cursor, limit).await
    }

    async fn public_list(
        &self,
        repository: String,
        state: String,
        cursor: String,
        limit: i64,
    ) -> Result<MergeRequestPage, Error> {
        let page = self
            .list_as(
                Reader::Public,
                repository,
                state,
                String::new(),
                String::new(),
                cursor,
                limit,
                false,
            )
            .await?;
        Ok(page.without_user_ids())
    }

    async fn public_get(
        &self,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<MergeRequestView, Error> {
        Ok(self
            .get_as(Reader::Public, merge_request_id, cursor, limit)
            .await?
            .without_user_ids())
    }

    async fn public_timeline(
        &self,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<TimelinePage, Error> {
        Ok(self
            .timeline_as(Reader::Public, merge_request_id, cursor, limit)
            .await?
            .without_user_ids())
    }

    async fn revision_comments(
        &self,
        identity: Identity,
        repository: String,
        revision: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionCommentPage, Error> {
        let caller = Self::caller(&identity)?;
        check_lore_id("repository", &repository)?;
        check_revision(&revision)?;
        let after = decode_cursor(&cursor)?;
        let limit = check_revision_comments_limit(limit)?;
        if !self.may_read(&caller, &repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        self.store
            .list_revision_comments(&repository, &revision, after.as_ref(), limit)
            .await
            .map_err(internal)
    }

    async fn comment_revision(
        &self,
        identity: Identity,
        repository: String,
        revision: String,
        body: String,
        file: String,
        line: i64,
        side: String,
        thread_root: String,
    ) -> Result<RevisionComment, Error> {
        let caller = Self::caller(&identity)?;
        check_lore_id("repository", &repository)?;
        check_revision(&revision)?;
        check_comment_placement(&body, &file, line, &side)?;
        let thread_root = if thread_root.is_empty() {
            None
        } else {
            Some(revision_comment_id("thread_root", &thread_root)?)
        };
        let generation = self
            .store
            .registration_generation(&self.store.pool, &repository)
            .await
            .map_err(internal)?;
        if !self.may_read(&caller, &repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        let author_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_open(&repository, &caller, &[], generation).await?;
        if let Some(root) = &thread_root {
            self.store
                .check_revision_thread_root_tx(&mut tx, &repository, &revision, root)
                .await?;
        }
        let new = NewRevisionComment {
            repository: &repository,
            revision: &revision,
            author_id: &caller,
            author_handle: &author_handle,
            body: &body,
            file: &file,
            line,
            side: &side,
            thread_root: thread_root.as_deref(),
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
