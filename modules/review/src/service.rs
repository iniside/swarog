use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use accountsapi::Directory;
use async_trait::async_trait;
use authzapi::{AuthzQuery, Principal, PrincipalKind, Resources};
use bus::{AnyTx, Bus};
use lorehubapi::{Revisions, AUTHZ_KIND, READ_ACTION};
use opsapi::{Error, Identity};
use reviewapi::{
    MergeRequest, MergeRequestPage, MergeRequestView, User, RepositoryCount, RepositoryRules, ReviewComment, Reviewer,
    ViewedFilePage, MAX_BODY_BYTES, MAX_COUNTED_REPOSITORIES, MAX_OVERRIDE_REASON_BYTES, MAX_FILE_BYTES, MAX_ID_BYTES, MAX_VIEWED_FILES, REVIEWER_APPROVED,
    REVIEWER_CHANGES_REQUESTED, SIDE_NEW, SIDE_OLD, STATE_CLOSED, STATE_DRAFT, STATE_MERGED, STATE_OPEN, VERDICT_APPROVE,
    VERDICT_REQUEST_CHANGES,
};
use sqlx::{PgPool, Postgres, Transaction};

use crate::checks::{
    authz_error, check_create_bounds, check_lore_id, check_reviewer_handles, check_revision, check_text,
    check_title_description, comment_id, decode_cursor, decode_file_cursor, directory_unavailable, encode_file_cursor,
    mentioned_handles, merge_request_id, page, resolve_limit, HEAD_MOVED, OVERRIDE_COMMENT_PREFIX, OVERRIDE_HEAD_MOVED,
    OVERRIDE_NOT_ALLOWED, OVERRIDE_OF_DRAFT, MERGED_IS_FINAL, NOT_AUTHOR, NOT_A_DRAFT, NOT_CLOSED,
    NOT_OPEN, NO_MERGE_REQUEST, NO_REPOSITORY, NO_THREAD, OPEN_EXISTS, REPLY_IS_NOT_A_THREAD, REPOSITORY_PURGING,
    UNKNOWN_REVIEWER, VIEWED_FULL,
};
use crate::internal;
use crate::rules::{approvals_at_head, merge_blockers};
use crate::store::{is_open_pair_violation, ListFilter, NewComment, NewMergeRequest, Store};

pub struct Service {
    pub(crate) store: Store,
    pub(crate) bus: Arc<Bus>,
    /// Resolved in `init`; in a split process a `remote::Stub` provides each under the same key.
    pub(crate) query: OnceLock<Arc<dyn AuthzQuery>>,
    pub(crate) revisions: OnceLock<Arc<dyn Revisions>>,
    pub(crate) directory: OnceLock<Arc<dyn Directory>>,
}

impl Service {
    pub fn new(pool: PgPool, bus: Arc<Bus>) -> Service {
        Service {
            store: Store { pool },
            bus,
            query: OnceLock::new(),
            revisions: OnceLock::new(),
            directory: OnceLock::new(),
        }
    }

    fn query(&self) -> &Arc<dyn AuthzQuery> {
        self.query.get().expect("review.init must resolve authz before any op")
    }

    pub(crate) fn revisions(&self) -> &Arc<dyn Revisions> {
        self.revisions.get().expect("review.init must resolve lorehub before any op")
    }

    pub(crate) fn directory(&self) -> &Arc<dyn Directory> {
        self.directory.get().expect("review.init must resolve the accounts directory before any op")
    }

    fn caller(identity: &Identity) -> Result<String, Error> {
        identity
            .user_id()
            .map(str::to_string)
            .ok_or_else(|| Error::invalid("missing user identity"))
    }

    /// The lorehub actions `caller` holds on `repository`, globally or on the repository.
    pub(crate) async fn held_actions(&self, caller: &str, repository: &str) -> Result<Vec<String>, Error> {
        let principal = Principal { kind: PrincipalKind::User, id: caller.to_string() };
        let held = self
            .query()
            .actions(principal, AUTHZ_KIND.into(), Some(repository.to_string()))
            .await
            .map_err(authz_error)?;
        Ok(held.global.into_iter().chain(held.resource).collect())
    }

    /// Whether `caller` holds `read` on `repository`, globally or on the repository.
    pub(crate) async fn may_read(&self, caller: &str, repository: &str) -> Result<bool, Error> {
        Ok(self.held_actions(caller, repository).await?.iter().any(|action| action == READ_ACTION))
    }

    /// The repositories `caller` may read: `None` when its global role holds `read`, else every one
    /// it holds `read` on, paged to the end.
    async fn readable_repositories(&self, caller: &str) -> Result<Option<Vec<String>>, Error> {
        let principal = Principal { kind: PrincipalKind::User, id: caller.to_string() };
        let mut repositories = Vec::new();
        let mut cursor = None;
        loop {
            let page = self
                .query()
                .resources_for(
                    principal.clone(),
                    AUTHZ_KIND.into(),
                    READ_ACTION.into(),
                    cursor.clone(),
                    authzapi::MAX_PAGE_LIMIT,
                )
                .await
                .map_err(authz_error)?;
            match page {
                Resources::All => return Ok(None),
                Resources::Only { resources, next } => {
                    repositories.extend(resources);
                    match next {
                        Some(next) if cursor.as_ref() == Some(&next) => {
                            return Err(Error::unavailable("authz: a resources page repeated its cursor"));
                        }
                        Some(next) => cursor = Some(next),
                        None => return Ok(Some(repositories)),
                    }
                }
            }
        }
    }

    /// The reviewers' `(user_id, handle)` in the order named. An unknown handle, a user who
    /// may not read `repository`, the author's own, or one user named twice is Invalid.
    async fn resolve_reviewers(&self, author: &str, repository: &str, handles: &[String])
        -> Result<Vec<(String, String)>, Error> {
        let lookups = handles.iter().map(|h| self.directory().find_by_handle(h.clone()));
        let found = futures::future::try_join_all(lookups).await.map_err(directory_unavailable)?;
        let mut seen = HashSet::new();
        let mut reviewers = Vec::with_capacity(found.len());
        for summary in found {
            let summary = summary.ok_or_else(|| Error::invalid(UNKNOWN_REVIEWER))?;
            if summary.user_id.eq_ignore_ascii_case(author) {
                return Err(Error::invalid("the author cannot be a reviewer"));
            }
            if !seen.insert(summary.user_id.to_ascii_lowercase()) {
                return Err(Error::invalid("a reviewer is named twice"));
            }
            reviewers.push((summary.user_id, summary.handle));
        }
        let reads = futures::future::try_join_all(reviewers.iter().map(|(id, _)| self.may_read(id, repository))).await?;
        if reads.contains(&false) {
            return Err(Error::invalid(UNKNOWN_REVIEWER));
        }
        Ok(reviewers)
    }

    /// The users `body` mentions who may read `repository`, in mention order; an unknown handle,
    /// the actor's own and a repeated user are left out. A body without a mention calls nobody.
    /// The user-id dedup is the authority for "once": the directory folds handle case its own way
    /// (Postgres `lower`), not like `str::to_lowercase`, so two distinct handles can name one user.
    async fn resolve_mentions(&self, actor: &str, repository: &str, body: &str) -> Result<Vec<String>, Error> {
        let handles = mentioned_handles(body);
        if handles.is_empty() {
            return Ok(Vec::new());
        }
        let lookups = handles.into_iter().map(|h| self.directory().find_by_handle(h.to_string()));
        let found = futures::future::try_join_all(lookups).await.map_err(directory_unavailable)?;
        let mut seen = HashSet::new();
        let users: Vec<String> = found
            .into_iter()
            .flatten()
            .map(|summary| summary.user_id)
            .filter(|id| !id.eq_ignore_ascii_case(actor) && seen.insert(id.to_ascii_lowercase()))
            .collect();
        let reads = futures::future::try_join_all(users.iter().map(|id| self.may_read(id, repository))).await?;
        Ok(users.into_iter().zip(reads).filter_map(|(id, read)| read.then_some(id)).collect())
    }

    /// The merge request when it exists and `caller` may read its repository; the same NotFound
    /// otherwise.
    async fn readable(&self, caller: &str, id: &str) -> Result<MergeRequest, Error> {
        let Some(merge_request) = self.store.merge_request(id).await.map_err(internal)? else {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        };
        if !self.may_read(caller, &merge_request.repository).await? {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        }
        Ok(merge_request)
    }

    /// Takes the locks of `writer`, the user a row is stored for, and of the `named` reviewers,
    /// before any repository lock. A purged writer is NotFound `gone`; a purged named user is
    /// Invalid like an unknown handle.
    async fn lock_users(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        writer: Option<&str>,
        named: &[&str],
        gone: &'static str,
    ) -> Result<(), Error> {
        let users: Vec<&str> = writer.into_iter().chain(named.iter().copied()).collect();
        if users.is_empty() {
            return Ok(());
        }
        let purged = self.store.lock_users_tx(tx, &users).await.map_err(internal)?;
        if writer.is_some_and(|writer| purged.iter().any(|p| p == writer)) {
            return Err(Error::not_found(gone));
        }
        if !purged.is_empty() {
            return Err(Error::invalid(UNKNOWN_REVIEWER));
        }
        Ok(())
    }

    /// A write on an open merge request; see [`Service::begin_in`].
    async fn begin_write(
        &self,
        merge_request: &MergeRequest,
        writer: Option<&str>,
        named: &[&str],
    ) -> Result<Transaction<'static, Postgres>, Error> {
        self.begin_in(merge_request, STATE_OPEN, writer, named).await
    }

    /// A write on a merge request in state `required`: the users' locks (see
    /// [`Service::lock_users`]), the repository's lock and tombstone, then the merge request's row
    /// lock, so its state cannot change before the commit. Every write, `close` and `reopen`
    /// included, locks the same row. Any other state is Conflict.
    async fn begin_in(
        &self,
        merge_request: &MergeRequest,
        required: &str,
        writer: Option<&str>,
        named: &[&str],
    ) -> Result<Transaction<'static, Postgres>, Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        self.lock_users(&mut tx, writer, named, NO_MERGE_REQUEST).await?;
        self.store.lock_repository_tx(&mut tx, &merge_request.repository).await.map_err(internal)?;
        if self.store.repository_purged_tx(&mut tx, &merge_request.repository).await.map_err(internal)? {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        }
        match self.store.lock_state_tx(&mut tx, &merge_request.id).await.map_err(internal)? {
            None => Err(Error::not_found(NO_MERGE_REQUEST)),
            Some(state) if state == required => Ok(tx),
            Some(_) if required == STATE_OPEN => Err(Error::conflict(NOT_OPEN)),
            Some(state) if state == STATE_MERGED => Err(Error::conflict(MERGED_IS_FINAL)),
            Some(_) => Err(Error::conflict(NOT_CLOSED)),
        }
    }

    /// Answers [`NO_THREAD`] unless `comment_id` is a top-level comment of `merge_request_id`.
    async fn check_thread_root(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        merge_request_id: &str,
        comment_id: &str,
    ) -> Result<(), Error> {
        match self.store.is_reply_tx(tx, merge_request_id, comment_id).await.map_err(internal)? {
            None => Err(Error::invalid(NO_THREAD)),
            Some(true) => Err(Error::invalid(REPLY_IS_NOT_A_THREAD)),
            Some(false) => Ok(()),
        }
    }

    /// Opens the transaction of a new merge request by `author` naming the `named` reviewers: the
    /// users' locks, the repository's lock and tombstone, and the registration `generation` read
    /// before access was checked. A swept tombstone or a purged author is NotFound; a pending
    /// tombstone, one marked to clear, or a moved generation is Unavailable.
    pub(crate) async fn begin_open(
        &self,
        repository: &str,
        author: &str,
        named: &[&str],
        generation: i64,
    ) -> Result<Transaction<'static, Postgres>, Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        self.lock_users(&mut tx, Some(author), named, NO_REPOSITORY).await?;
        self.store.lock_repository_tx(&mut tx, repository).await.map_err(internal)?;
        match self.store.repository_tombstone_tx(&mut tx, repository).await.map_err(internal)? {
            Some((true, false)) => return Err(Error::not_found(NO_REPOSITORY)),
            Some(_) => return Err(Error::unavailable(REPOSITORY_PURGING)),
            None => {}
        }
        if self.store.registration_generation(&mut *tx, repository).await.map_err(internal)? != generation {
            return Err(Error::unavailable(REPOSITORY_PURGING));
        }
        Ok(tx)
    }

    /// Inserts `new` with its `reviewers` in a transaction [`Service::begin_open`] opened, queues its
    /// source re-check and emits `review.opened`. An open merge request between the same branches
    /// is Conflict [`OPEN_EXISTS`].
    pub(crate) async fn insert_opened(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        new: &NewMergeRequest<'_>,
        reviewers: Vec<(String, String)>,
    ) -> Result<MergeRequest, Error> {
        let merge_request = match self.store.insert_merge_request_tx(tx, new).await {
            Ok(mr) => mr,
            Err(e) if is_open_pair_violation(&e) => return Err(Error::conflict(OPEN_EXISTS)),
            Err(e) => return Err(internal(e)),
        };
        self.store
            .insert_reviewers_tx(tx, &merge_request.id, &reviewers)
            .await
            .map_err(internal)?;
        // A push delivered between the caller's head read and this insert moved no merge request.
        self.store
            .queue_source_recheck_tx(tx, &merge_request)
            .await
            .map_err(internal)?;
        let event = reviewevents::Opened {
            merge_request_id: merge_request.id.clone(),
            repository: merge_request.repository.clone(),
            number: merge_request.number,
            source_branch: merge_request.source_branch.clone(),
            target_branch: merge_request.target_branch.clone(),
            title: merge_request.title.clone(),
            description: merge_request.description.clone(),
            author_id: new.author_id.to_string(),
            author_handle: new.author_handle.to_string(),
            draft: merge_request.draft,
            reviewer_ids: reviewers.into_iter().map(|(id, _)| id).collect(),
        };
        self.bus
            .emit_tx(AnyTx::new(&mut **tx), &reviewevents::OPENED, &event)
            .await
            .map_err(internal)?;
        Ok(merge_request)
    }

    pub(crate) async fn handle_of(&self, user_id: &str) -> Result<String, Error> {
        let summaries = self
            .directory()
            .users_by_id(vec![user_id.to_string()])
            .await
            .map_err(directory_unavailable)?;
        Ok(summaries
            .into_iter()
            .find(|s| s.user_id.eq_ignore_ascii_case(user_id))
            .map(|s| s.handle)
            .unwrap_or_default())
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
    ) -> Result<MergeRequestPage, Error> {
        let caller = Self::caller(&identity)?;
        if !repository.is_empty() {
            check_lore_id("repository", &repository)?;
        }
        let state = match state.as_str() {
            "" => None,
            STATE_OPEN | STATE_DRAFT | STATE_CLOSED | STATE_MERGED => Some(state.as_str()),
            _ => return Err(Error::invalid("state must be open, draft, closed, merged or empty")),
        };
        check_text("author_id", &author_id, MAX_ID_BYTES, false)?;
        check_text("reviewer_id", &reviewer_id, MAX_ID_BYTES, false)?;
        let before = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let repositories = if repository.is_empty() {
            match self.readable_repositories(&caller).await? {
                Some(readable) if readable.is_empty() => return Ok(MergeRequestPage::default()),
                readable => readable,
            }
        } else if self.may_read(&caller, &repository).await? {
            Some(vec![repository])
        } else {
            return Err(Error::not_found(NO_REPOSITORY));
        };
        let filter = ListFilter {
            repositories: repositories.as_deref(),
            author_id: Some(author_id.as_str()).filter(|id| !id.is_empty()),
            reviewer_id: Some(reviewer_id.as_str()).filter(|id| !id.is_empty()),
        };
        let (rows, counts) = futures::try_join!(
            self.store.list(&filter, state, before.as_ref(), limit + 1),
            self.store.counts(&filter),
        )
        .map_err(internal)?;
        let (items, next_cursor) = page(rows, limit);
        Ok(MergeRequestPage { items, next_cursor, counts })
    }

    async fn open_counts(&self, identity: Identity, repositories: Vec<String>) -> Result<Vec<RepositoryCount>, Error> {
        let caller = Self::caller(&identity)?;
        if repositories.len() > MAX_COUNTED_REPOSITORIES {
            return Err(Error::invalid(format!("at most {MAX_COUNTED_REPOSITORIES} repositories")));
        }
        repositories.iter().try_for_each(|id| check_lore_id("a repository", id))?;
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
        let counted: HashMap<String, i64> = self.store.open_counts(&asked).await.map_err(internal)?.into_iter().collect();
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
        let id = self::merge_request_id(&merge_request_id)?;
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let merge_request = self.readable(&caller, &id).await?;
        let (reviewers, rules, rows, (override_head, override_by, override_reason)) = futures::try_join!(
            self.store.reviewers(&id),
            self.store.rules(&merge_request.repository),
            self.store.comments(&id, after.as_ref(), limit + 1),
            self.store.override_of(&id),
        )
        .map_err(internal)?;
        let approvals = approvals_at_head(&reviewers);
        let merge_blockers = merge_blockers(&merge_request, &reviewers, &rules, &override_head);
        let (comments, next_cursor) = page(rows, limit);
        Ok(MergeRequestView {
            merge_request,
            reviewers,
            approvals,
            comments,
            next_cursor,
            merge_allowed: merge_blockers.is_empty(),
            merge_blockers,
            override_head,
            override_reason,
            override_by,
        })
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
        let generation = self.store.registration_generation(&self.store.pool, &repository).await.map_err(internal)?;
        if !self.may_read(&caller, &repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        let reviewers = self.resolve_reviewers(&caller, &repository, &reviewers).await?;
        let author_handle = self.handle_of(&caller).await?;
        let source = self.revisions().branch_head(repository.clone(), source_branch.clone()).await?;
        let target = self.revisions().branch_head(repository.clone(), target_branch.clone()).await?;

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
        let merge_request = self.readable(&caller, &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let Some(ready) = self.store.clear_draft_tx(&mut tx, &id).await.map_err(internal)? else {
            return Err(Error::invalid(NOT_A_DRAFT));
        };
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

    async fn edit(&self, identity: Identity, merge_request_id: String, title: String, description: String)
        -> Result<MergeRequest, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_title_description(&title, &description)?;
        let merge_request = self.readable(&caller, &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let (edited, changed) = self.store.edit_tx(&mut tx, &id, &title, &description).await.map_err(internal)?;
        if !changed {
            return Ok(edited);
        }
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

    async fn set_reviewers(&self, identity: Identity, merge_request_id: String, reviewers: Vec<String>)
        -> Result<Vec<Reviewer>, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_reviewer_handles(&reviewers)?;
        let merge_request = self.readable(&caller, &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        let named = self.resolve_reviewers(&caller, &merge_request.repository, &reviewers).await?;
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
        self.store.replace_reviewers_tx(&mut tx, &id, &named).await.map_err(internal)?;
        let updated = self.store.touch_tx(&mut tx, &id).await.map_err(internal)?;
        let after = self.store.reviewers_tx(&mut tx, &id).await.map_err(internal)?;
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
    ) -> Result<ReviewComment, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_text("body", &body, MAX_BODY_BYTES, true)?;
        check_text("file", &file, MAX_FILE_BYTES, false)?;
        if line < 0 {
            return Err(Error::invalid("line must not be negative"));
        }
        if line > 0 && file.is_empty() {
            return Err(Error::invalid("a line needs a file"));
        }
        if line > 0 && side != SIDE_OLD && side != SIDE_NEW {
            return Err(Error::invalid(format!("a line needs side {SIDE_OLD:?} or {SIDE_NEW:?}")));
        }
        if line == 0 && !side.is_empty() {
            return Err(Error::invalid("a side needs a line"));
        }
        if !revision.is_empty() {
            check_revision(&revision)?;
        }
        let thread_root = if thread_root.is_empty() { None } else { Some(comment_id("thread_root", &thread_root)?) };
        let merge_request = self.readable(&caller, &id).await?;
        let actor_handle = self.handle_of(&caller).await?;
        let mentioned_ids = self.resolve_mentions(&caller, &merge_request.repository, &body).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let (draft, reviewer_ids) = self.store.draft_and_reviewer_ids_tx(&mut tx, &id).await.map_err(internal)?;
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
        let merge_request = self.readable(&caller, &id).await?;
        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        self.check_thread_root(&mut tx, &id, &comment_id).await?;
        self.store.resolve_tx(&mut tx, &comment_id).await.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    async fn review(&self, identity: Identity, merge_request_id: String, verdict: String, body: String, head: String)
        -> Result<Reviewer, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        let state = match verdict.as_str() {
            VERDICT_APPROVE => REVIEWER_APPROVED,
            VERDICT_REQUEST_CHANGES => REVIEWER_CHANGES_REQUESTED,
            _ => return Err(Error::invalid("verdict must be approve or request_changes")),
        };
        check_text("body", &body, MAX_BODY_BYTES, false)?;
        if !head.is_empty() {
            check_revision(&head)?;
        }
        let merge_request = self.readable(&caller, &id).await?;
        if merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::invalid("the author cannot review their own merge request"));
        }
        let actor_handle = self.handle_of(&caller).await?;
        let mentioned_ids = self.resolve_mentions(&caller, &merge_request.repository, &body).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let reviewer = self
            .store
            .set_reviewer_state_tx(&mut tx, &id, &caller, &actor_handle, state, &head)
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
            self.store.insert_comment_tx(&mut tx, &new).await.map_err(internal)?.id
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
        let merge_request = self.readable(&caller, &id).await?;
        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        if viewed == 1 {
            let (marked, has_file) = self.store.viewed_count_tx(&mut tx, &id, &caller, &file).await.map_err(internal)?;
            if !has_file && marked >= MAX_VIEWED_FILES as i64 {
                return Err(Error::conflict(VIEWED_FULL));
            }
            self.store.mark_viewed_tx(&mut tx, &id, &caller, &file, &revision).await.map_err(internal)?;
        } else {
            self.store.unmark_viewed_tx(&mut tx, &id, &caller, &file).await.map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    async fn viewed_files(&self, identity: Identity, merge_request_id: String, cursor: String, limit: i64)
        -> Result<ViewedFilePage, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        let after = decode_file_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        self.readable(&caller, &id).await?;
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
        let merge_request = self.readable(&caller, &id).await?;
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let closed = self.store.close_tx(&mut tx, &id, &caller, &actor_handle).await.map_err(internal)?;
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
        let merge_request = self.readable(&caller, &id).await?;
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_in(&merge_request, STATE_CLOSED, Some(&caller), &[]).await?;
        let reopened = match self.store.reopen_tx(&mut tx, &id).await {
            Ok(mr) => mr,
            Err(e) if is_open_pair_violation(&e) => return Err(Error::conflict(OPEN_EXISTS)),
            Err(e) => return Err(internal(e)),
        };
        // Target pushes while the request was closed were not checked.
        self.store
            .queue_merge_check_tx(&mut tx, &reopened.repository, &reopened.target_branch, &reopened.base_head, "", None)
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

    async fn set_rules(&self, identity: Identity, repository: String, rules: RepositoryRules, revision: i64)
        -> Result<RepositoryRules, Error> {
        let caller = Self::caller(&identity)?;
        self.set_repository_rules(&caller, &repository, &rules, revision).await
    }

    /// The rules are read under the repository's lock, which `set_rules` takes too, and the head
    /// is compared in the write, after the row lock a push's update waits on.
    async fn override_review(&self, identity: Identity, merge_request_id: String, head: String, reason: String)
        -> Result<ReviewComment, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        check_revision(&head)?;
        check_text("reason", &reason, MAX_OVERRIDE_REASON_BYTES, true)?;
        let merge_request = self.readable(&caller, &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        let actor_handle = self.handle_of(&caller).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        if !self.store.rules_tx(&mut tx, &merge_request.repository).await.map_err(internal)?.override_allowed {
            return Err(Error::forbidden(OVERRIDE_NOT_ALLOWED));
        }
        let (draft, reviewer_ids) = self.store.draft_and_reviewer_ids_tx(&mut tx, &id).await.map_err(internal)?;
        if draft != 0 {
            return Err(Error::invalid(OVERRIDE_OF_DRAFT));
        }
        if !self.store.set_override_tx(&mut tx, &id, &head, &caller, &reason).await.map_err(internal)? {
            return Err(Error::conflict(OVERRIDE_HEAD_MOVED));
        }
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
}
