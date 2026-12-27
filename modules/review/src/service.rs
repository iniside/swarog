use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use accountsapi::{Agents, Directory, ReportTokens};
use async_trait::async_trait;
use authzapi::AuthzQuery;
use bus::Bus;
use lorehubapi::{Changes, Merges, Revisions};
use opsapi::{Error, Identity};
use reviewapi::{
    BranchApproval, BranchApprovals, BranchCleanup, ChangeAnswer, DraftComment, MergeAnswer, MergeRequest,
    MergeRequestPage, MergeRequestView, MergeRevisionRef, MergedSource, OwnersAsked, PathOwners, ProposedChange,
    RepositoryCount, RepositoryRules, RequiredChecks, ReviewActivityPage, ReviewComment, Reviewer, RevisionComment,
    RevisionCommentPage, RevisionStatus, SetOwnerRule, SourceBranchDeletion, SuggestionAnswer, TimelinePage,
    UpdateAnswer, User, ViewedFilePage, MAX_COUNTED_REPOSITORIES, MAX_FILE_BYTES, MAX_VIEWED_FILES, STATE_CLOSED,
    TIMELINE_CLOSED, TIMELINE_EDITED, TIMELINE_READY, TIMELINE_REOPENED,
};
use sqlx::PgPool;

use crate::checks::{
    check_create_bounds, check_lore_id, check_merge_revisions, check_reviewer_handles, check_revision, check_text,
    check_title_description, decode_file_cursor, encode_file_cursor, merge_request_id, resolve_limit, MERGE_RUNNING,
    NOT_AUTHOR, NOT_A_DRAFT, NOT_WRITER, NO_REPOSITORY, OPEN_EXISTS, SOURCE_DELETED, VIEWED_FULL,
};
use crate::internal;
use crate::merging::Merging;
use crate::public_reads::WithoutUserIds;
use crate::revision_comments_store::NewRevisionComment;
use crate::service_helpers::Reader;
use crate::source_checks::{see_branch, Seen};
use crate::statuses::Report;
use crate::store::{is_open_pair_violation, NewMergeRequest, Store};
use crate::store_source_checks::CheckFor;
use crate::webhook_source;

/// A clone is the same service: every field is shared.
#[derive(Clone)]
pub struct Service {
    pub(crate) store: Store,
    pub(crate) bus: Arc<Bus>,
    /// Resolved in `init`; in a split process a `remote::Stub` provides each under the same key.
    pub(crate) query: OnceLock<Arc<dyn AuthzQuery>>,
    pub(crate) revisions: OnceLock<Arc<dyn Revisions>>,
    pub(crate) merges: OnceLock<Arc<dyn Merges>>,
    pub(crate) changes: OnceLock<Arc<dyn Changes>>,
    pub(crate) directory: OnceLock<Arc<dyn Directory>>,
    pub(crate) agents: OnceLock<Arc<dyn Agents>>,
    pub(crate) report_tokens: OnceLock<Arc<dyn ReportTokens>>,
    pub(crate) merging: Arc<Merging>,
}

impl Service {
    pub fn new(pool: PgPool, bus: Arc<Bus>) -> Service {
        Service {
            store: Store { pool },
            bus,
            query: OnceLock::new(),
            revisions: OnceLock::new(),
            merges: OnceLock::new(),
            changes: OnceLock::new(),
            directory: OnceLock::new(),
            agents: OnceLock::new(),
            report_tokens: OnceLock::new(),
            merging: Arc::default(),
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

    pub(crate) fn merges(&self) -> &Arc<dyn Merges> {
        self.merges
            .get()
            .expect("review.init must resolve lorehub before any op")
    }

    pub(crate) fn changes(&self) -> &Arc<dyn Changes> {
        self.changes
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

    pub(crate) fn report_tokens(&self) -> &Arc<dyn ReportTokens> {
        self.report_tokens
            .get()
            .expect("review.init must resolve accounts' report tokens before any op")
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
        let merge_request = self.insert_opened(&mut tx, &new, &source.name, reviewers).await?;
        tx.commit().await.map_err(internal)?;
        Ok(merge_request)
    }

    async fn propose_change(
        &self,
        identity: Identity,
        change: ProposedChange,
        token: String,
    ) -> Result<ChangeAnswer, Error> {
        self.propose_as(Self::caller(&identity)?, change, token).await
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
        webhook_source::emit(&self.bus, &mut tx, &reviewevents::UPDATED, &event)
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
        webhook_source::emit(&self.bus, &mut tx, &reviewevents::UPDATED, &event)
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
        let after = self
            .reviewers_changed(&mut tx, &id, (&caller, &actor_handle), &detail, added_reviewer_ids)
            .await?;
        tx.commit().await.map_err(internal)?;
        Ok(after)
    }

    async fn ask_owners(&self, identity: Identity, merge_request_id: String) -> Result<OwnersAsked, Error> {
        let caller = Self::caller(&identity)?;
        self.ask_rule_owners(&caller, &merge_request_id).await
    }

    async fn merge_now(
        &self,
        identity: Identity,
        merge_request_id: String,
        head: String,
        kind: String,
        token: String,
    ) -> Result<MergeAnswer, Error> {
        let caller = Self::caller(&identity)?;
        self.merge_as(&caller, &merge_request_id, &head, &kind, token).await
    }

    async fn update_branch(
        &self,
        identity: Identity,
        merge_request_id: String,
        head: String,
        token: String,
    ) -> Result<UpdateAnswer, Error> {
        let caller = Self::caller(&identity)?;
        self.update_as(&caller, &merge_request_id, &head, token).await
    }

    async fn apply_suggestion(
        &self,
        identity: Identity,
        merge_request_id: String,
        comment_id: String,
        head: String,
        token: String,
    ) -> Result<SuggestionAnswer, Error> {
        let caller = Self::caller(&identity)?;
        self.apply_as(&caller, &merge_request_id, &comment_id, &head, token)
            .await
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
        self.add_comment(
            caller,
            merge_request_id,
            body,
            file,
            line,
            side,
            revision,
            thread_root,
            model,
            agent_type,
        )
        .await
    }

    async fn save_draft(
        &self,
        identity: Identity,
        merge_request_id: String,
        draft_id: String,
        body: String,
        file: String,
        line: i64,
        side: String,
        revision: String,
        thread_root: String,
    ) -> Result<DraftComment, Error> {
        let caller = Self::caller(&identity)?;
        self.store_draft(
            caller,
            merge_request_id,
            draft_id,
            body,
            file,
            line,
            side,
            revision,
            thread_root,
        )
        .await
    }

    async fn delete_draft(&self, identity: Identity, merge_request_id: String, draft_id: String) -> Result<(), Error> {
        let caller = Self::caller(&identity)?;
        self.drop_draft(caller, merge_request_id, draft_id).await
    }

    async fn drafts(&self, identity: Identity, merge_request_id: String) -> Result<Vec<DraftComment>, Error> {
        let caller = Self::caller(&identity)?;
        self.own_drafts(caller, merge_request_id).await
    }

    async fn resolve(&self, identity: Identity, merge_request_id: String, comment_id: String) -> Result<(), Error> {
        let caller = Self::caller(&identity)?;
        self.resolve_thread(caller, merge_request_id, comment_id).await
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
        draft_ids: Vec<String>,
    ) -> Result<Reviewer, Error> {
        let caller = Self::caller(&identity)?;
        self.record_verdict(
            caller,
            merge_request_id,
            verdict,
            body,
            head,
            model,
            agent_type,
            draft_ids,
        )
        .await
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
        if self.store.attempt_open_tx(&mut tx, &id).await.map_err(internal)? {
            return Err(Error::conflict(MERGE_RUNNING));
        }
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
        webhook_source::emit(&self.bus, &mut tx, &reviewevents::CLOSED, &event)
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
        // An open or merged request is refused below for its state, whatever became of its branch.
        if merge_request.state == STATE_CLOSED {
            let source = see_branch(self, &merge_request.repository, &merge_request.source_branch).await?;
            if matches!(source, Seen::Gone) {
                return Err(Error::conflict(SOURCE_DELETED));
            }
        }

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
        self.store.reread_owners_tx(&mut *tx, &id).await.map_err(internal)?;
        // The branch may be deleted between the read above and this transaction.
        self.store
            .queue_source_check_tx(
                &mut tx,
                &reopened.repository,
                &reopened.source_branch,
                "",
                CheckFor::Existence,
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
        webhook_source::emit(&self.bus, &mut tx, &reviewevents::REOPENED, &event)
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

    async fn override_review(
        &self,
        identity: Identity,
        merge_request_id: String,
        head: String,
        reason: String,
    ) -> Result<ReviewComment, Error> {
        let caller = Self::caller(&identity)?;
        self.override_at_head(caller, &merge_request_id, &head, &reason).await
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
        self.revision_comment_page(&caller, &repository, &revision, &cursor, limit)
            .await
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
        let new = NewRevisionComment {
            repository: &repository,
            revision: &revision,
            author_id: &caller,
            author_handle: "",
            body: &body,
            file: &file,
            line,
            side: &side,
            thread_root: Some(thread_root.as_str()).filter(|root| !root.is_empty()),
        };
        self.add_revision_comment(new).await
    }

    async fn set_required_checks(
        &self,
        identity: Identity,
        repository: String,
        contexts: Vec<String>,
        revision: i64,
    ) -> Result<RequiredChecks, Error> {
        let caller = Self::caller(&identity)?;
        self.set_repository_checks(&caller, &repository, &contexts, revision)
            .await
    }

    async fn report_status(
        &self,
        token: String,
        repository: String,
        revision: String,
        context: String,
        state: String,
        description: String,
        url: String,
    ) -> Result<(), Error> {
        let report = Report {
            repository: &repository,
            revision: &revision,
            context: &context,
            state: &state,
            description: &description,
            url: &url,
        };
        self.store_report(token, report).await
    }

    async fn revision_statuses(
        &self,
        identity: Identity,
        repository: String,
        revision: String,
    ) -> Result<Vec<RevisionStatus>, Error> {
        let caller = Self::caller(&identity)?;
        self.statuses_as(Reader::User(&caller), &repository, &revision).await
    }

    async fn public_revision_statuses(
        &self,
        repository: String,
        revision: String,
    ) -> Result<Vec<RevisionStatus>, Error> {
        Ok(self
            .statuses_as(Reader::Public, &repository, &revision)
            .await?
            .into_iter()
            .map(WithoutUserIds::without_user_ids)
            .collect())
    }

    async fn delete_source_branches(
        &self,
        identity: Identity,
        merge_request_ids: Vec<String>,
    ) -> Result<Vec<SourceBranchDeletion>, Error> {
        let caller = Self::caller(&identity)?;
        self.delete_sources(&caller, &merge_request_ids).await
    }

    async fn set_branch_cleanup(
        &self,
        identity: Identity,
        repository: String,
        enabled: bool,
        revision: i64,
    ) -> Result<BranchCleanup, Error> {
        let caller = Self::caller(&identity)?;
        self.set_repository_cleanup(&caller, &repository, enabled, revision)
            .await
    }

    async fn set_branch_approvals(
        &self,
        identity: Identity,
        repository: String,
        branches: Vec<BranchApproval>,
        revision: i64,
    ) -> Result<BranchApprovals, Error> {
        let caller = Self::caller(&identity)?;
        self.set_repository_approvals(&caller, &repository, &branches, revision)
            .await
    }

    async fn set_path_owners(
        &self,
        identity: Identity,
        repository: String,
        rules: Vec<SetOwnerRule>,
        revision: i64,
    ) -> Result<PathOwners, Error> {
        let caller = Self::caller(&identity)?;
        self.set_repository_owners(&caller, &repository, &rules, revision).await
    }

    async fn merged_by_source(
        &self,
        identity: Identity,
        repository: String,
        branches: Vec<String>,
    ) -> Result<Vec<MergedSource>, Error> {
        let caller = Self::caller(&identity)?;
        self.merged_sources_as(Reader::User(&caller), &repository, &branches)
            .await
    }

    async fn public_merged_by_source(
        &self,
        repository: String,
        branches: Vec<String>,
    ) -> Result<Vec<MergedSource>, Error> {
        self.merged_sources_as(Reader::Public, &repository, &branches).await
    }
}
