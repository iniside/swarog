use std::collections::{HashMap, HashSet};

use authzapi::{Principal, PrincipalKind, Resources};
use futures::{StreamExt, TryStreamExt};
use lorehubapi::{AUTHZ_KIND, READ_ACTION, REVIEW_ACTION, WRITE_ACTION};
use opsapi::{Error, Identity};
use reviewapi::{MergeRequest, Reviewer, STATE_MERGED, STATE_OPEN, TIMELINE_OPENED, TIMELINE_REVIEWERS};
use sqlx::{Postgres, Transaction};

use crate::checks::{
    authz_error, directory_unavailable, mentioned_handles, MAX_MENTIONS, MERGED_IS_FINAL, NOT_CLOSED, NOT_OPEN,
    NO_MERGE_REQUEST, NO_REPOSITORY, NO_THREAD, OPEN_EXISTS, REPLY_IS_NOT_A_THREAD, REPOSITORY_PURGING,
    UNKNOWN_REVIEWER,
};
use crate::internal;
use crate::service::Service;
use crate::store::{is_open_pair_violation, NewMergeRequest};
use crate::store_source_checks::CheckFor;
use crate::webhook_source;

/// How many handles, and then how many users, the mentions of one write are asked about at once: all those of
/// one comment.
const MENTION_READS_AT_ONCE: usize = MAX_MENTIONS;

#[derive(Clone, Copy)]
pub(crate) enum Reader<'a> {
    User(&'a str),
    Public,
}

impl Service {
    pub(crate) fn caller(identity: &Identity) -> Result<String, Error> {
        identity
            .user_id()
            .map(str::to_string)
            .ok_or_else(|| Error::invalid("missing user identity"))
    }

    /// The lorehub actions `caller` holds on `repository`, globally or on the repository.
    pub(crate) async fn held_actions(&self, caller: &str, repository: &str) -> Result<Vec<String>, Error> {
        let principal = Principal {
            kind: PrincipalKind::User,
            id: caller.to_string(),
        };
        let held = self
            .query()
            .actions(principal, AUTHZ_KIND.into(), Some(repository.to_string()))
            .await
            .map_err(authz_error)?;
        Ok(held.global.into_iter().chain(held.resource).collect())
    }

    /// Whether `caller` holds `read` on `repository`, globally or on the repository.
    pub(crate) async fn may_read(&self, caller: &str, repository: &str) -> Result<bool, Error> {
        Ok(self
            .held_actions(caller, repository)
            .await?
            .iter()
            .any(|action| action == READ_ACTION))
    }

    /// Whether `caller` holds `write` on `repository`, globally or on the repository.
    pub(crate) async fn may_write(&self, caller: &str, repository: &str) -> Result<bool, Error> {
        Ok(self
            .held_actions(caller, repository)
            .await?
            .iter()
            .any(|action| action == WRITE_ACTION))
    }

    /// Whether `caller` may review on `repository`: it holds `write` or `review` there, globally or
    /// on the repository.
    pub(crate) async fn may_review(&self, caller: &str, repository: &str) -> Result<bool, Error> {
        let held = self.held_actions(caller, repository).await?;
        Ok(held
            .iter()
            .any(|action| action == WRITE_ACTION || action == REVIEW_ACTION))
    }

    /// Whether `caller` is `merge_request`'s author or holds `write` on its repository.
    pub(crate) async fn author_or_writer(&self, caller: &str, merge_request: &MergeRequest) -> Result<bool, Error> {
        if merge_request.author_id.eq_ignore_ascii_case(caller) {
            return Ok(true);
        }
        self.may_write(caller, &merge_request.repository).await
    }

    /// Whether `reader` may read `repository`: a user's `read`, else lorehub's anonymous client's.
    pub(crate) async fn reader_may_read(&self, reader: Reader<'_>, repository: &str) -> Result<bool, Error> {
        match reader {
            Reader::User(caller) => self.may_read(caller, repository).await,
            Reader::Public => self.revisions().public_read(repository.to_string()).await,
        }
    }

    /// The repositories `caller` may read: `None` when its global role holds `read`, else every one
    /// it holds `read` on, paged to the end.
    pub(crate) async fn readable_repositories(&self, caller: &str) -> Result<Option<Vec<String>>, Error> {
        let principal = Principal {
            kind: PrincipalKind::User,
            id: caller.to_string(),
        };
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
    /// may not review on `repository`, the author's own, or one user named twice is Invalid.
    pub(crate) async fn resolve_reviewers(
        &self,
        author: &str,
        repository: &str,
        handles: &[String],
    ) -> Result<Vec<(String, String)>, Error> {
        let lookups = handles.iter().map(|h| self.directory().find_by_handle(h.clone()));
        let found = futures::future::try_join_all(lookups)
            .await
            .map_err(directory_unavailable)?;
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
        let may =
            futures::future::try_join_all(reviewers.iter().map(|(id, _)| self.may_review(id, repository))).await?;
        if may.contains(&false) {
            return Err(Error::invalid(UNKNOWN_REVIEWER));
        }
        Ok(reviewers)
    }

    /// The users `body` mentions who may read `repository`; see [`Service::resolve_all_mentions`].
    pub(crate) async fn resolve_mentions(
        &self,
        actor: &str,
        repository: &str,
        body: &str,
    ) -> Result<Vec<String>, Error> {
        let mut resolved = self.resolve_all_mentions(actor, repository, &[body]).await?;
        Ok(resolved.pop().unwrap_or_default())
    }

    /// For each of `bodies` the users it mentions who may read `repository`, in mention order; an unknown handle,
    /// the actor's own and a user repeated in one body are left out. Each handle and each user is asked about once
    /// for all bodies, [`MENTION_READS_AT_ONCE`] at a time; bodies without a mention call nobody.
    /// The user-id dedup is the authority for "once": the directory folds handle case its own way
    /// (Postgres `lower`), not like `str::to_lowercase`, so two distinct handles can name one user.
    pub(crate) async fn resolve_all_mentions(
        &self,
        actor: &str,
        repository: &str,
        bodies: &[&str],
    ) -> Result<Vec<Vec<String>>, Error> {
        let named: Vec<Vec<&str>> = bodies.iter().map(|body| mentioned_handles(body)).collect();
        let mut seen = HashSet::new();
        let handles: Vec<&str> = named
            .iter()
            .flatten()
            .copied()
            .filter(|h| seen.insert(h.to_lowercase()))
            .collect();
        let lookups: Vec<_> = handles
            .iter()
            .map(|h| self.directory().find_by_handle(h.to_string()))
            .collect();
        let found: Vec<_> = futures::stream::iter(lookups)
            .buffered(MENTION_READS_AT_ONCE)
            .try_collect()
            .await
            .map_err(directory_unavailable)?;
        let ids: HashMap<String, String> = handles
            .iter()
            .zip(found)
            .filter_map(|(h, summary)| Some((h.to_lowercase(), summary?.user_id)))
            .filter(|(_, id)| !id.eq_ignore_ascii_case(actor))
            .collect();
        let users: Vec<&String> = ids.values().collect::<HashSet<_>>().into_iter().collect();
        let checks: Vec<_> = users.iter().map(|id| self.may_read(id, repository)).collect();
        let reads: Vec<bool> = futures::stream::iter(checks)
            .buffered(MENTION_READS_AT_ONCE)
            .try_collect()
            .await?;
        let readers: HashSet<&String> = users
            .into_iter()
            .zip(reads)
            .filter_map(|(id, read)| read.then_some(id))
            .collect();
        Ok(named
            .iter()
            .map(|handles| {
                let mut seen = HashSet::new();
                handles
                    .iter()
                    .filter_map(|h| ids.get(&h.to_lowercase()))
                    .filter(|id| readers.contains(id) && seen.insert(id.to_ascii_lowercase()))
                    .cloned()
                    .collect()
            })
            .collect())
    }

    /// The merge request when it exists and `reader` may read its repository; the same NotFound
    /// otherwise.
    pub(crate) async fn readable(&self, reader: Reader<'_>, id: &str) -> Result<MergeRequest, Error> {
        let Some(merge_request) = self.store.merge_request(id).await.map_err(internal)? else {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        };
        if !self.reader_may_read(reader, &merge_request.repository).await? {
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
        match self.lock_users_answering_purged(tx, writer, named, gone).await? {
            purged if purged.is_empty() => Ok(()),
            _ => Err(Error::invalid(UNKNOWN_REVIEWER)),
        }
    }

    /// [`Service::lock_users`] that answers the purged among `named`.
    pub(crate) async fn lock_users_answering_purged(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        writer: Option<&str>,
        named: &[&str],
        gone: &'static str,
    ) -> Result<Vec<String>, Error> {
        let users: Vec<&str> = writer.into_iter().chain(named.iter().copied()).collect();
        if users.is_empty() {
            return Ok(Vec::new());
        }
        let purged = self.store.lock_users_tx(tx, &users).await.map_err(internal)?;
        if writer.is_some_and(|writer| purged.iter().any(|p| p == writer)) {
            return Err(Error::not_found(gone));
        }
        Ok(purged)
    }

    /// A write on an open merge request; see [`Service::begin_in`].
    pub(crate) async fn begin_write(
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
    pub(crate) async fn begin_in(
        &self,
        merge_request: &MergeRequest,
        required: &str,
        writer: Option<&str>,
        named: &[&str],
    ) -> Result<Transaction<'static, Postgres>, Error> {
        let (tx, state) = self.begin_any(merge_request, writer, named).await?;
        match state.as_str() {
            state if state == required => Ok(tx),
            _ if required == STATE_OPEN => Err(Error::conflict(NOT_OPEN)),
            STATE_MERGED => Err(Error::conflict(MERGED_IS_FINAL)),
            _ => Err(Error::conflict(NOT_CLOSED)),
        }
    }

    /// A write a merge request takes in every state, with that state; the locks are those of
    /// [`Service::begin_in`].
    pub(crate) async fn begin_any(
        &self,
        merge_request: &MergeRequest,
        writer: Option<&str>,
        named: &[&str],
    ) -> Result<(Transaction<'static, Postgres>, String), Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        self.lock_users(&mut tx, writer, named, NO_MERGE_REQUEST).await?;
        let state = self.lock_merge_request(&mut tx, merge_request).await?;
        Ok((tx, state))
    }

    /// Takes the repository's lock, checks its tombstone and locks the merge request's row, answering its state.
    /// The users' locks come before.
    pub(crate) async fn lock_merge_request(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        merge_request: &MergeRequest,
    ) -> Result<String, Error> {
        self.store
            .lock_repository_tx(tx, &merge_request.repository)
            .await
            .map_err(internal)?;
        if self
            .store
            .repository_purged_tx(tx, &merge_request.repository)
            .await
            .map_err(internal)?
        {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        }
        self.store
            .lock_state_tx(tx, &merge_request.id)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found(NO_MERGE_REQUEST))
    }

    /// Stamps a merge request whose reviewers changed, records `detail` on its timeline and emits `review.updated`
    /// with `added`, the user ids added. Answers the reviewers as they now stand.
    pub(crate) async fn reviewers_changed(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        id: &str,
        (actor, actor_handle): (&str, &str),
        detail: &str,
        added: Vec<String>,
    ) -> Result<Vec<Reviewer>, Error> {
        let updated = self.store.touch_tx(tx, id).await.map_err(internal)?;
        let after = self.store.reviewers_tx(tx, id).await.map_err(internal)?;
        self.store
            .insert_timeline_tx(tx, id, TIMELINE_REVIEWERS, Some(actor), actor_handle, detail)
            .await
            .map_err(internal)?;
        let event = reviewevents::Updated {
            merge_request_id: id.to_string(),
            change: reviewevents::Change::Reviewers,
            repository: updated.repository,
            number: updated.number,
            title: updated.title,
            description: updated.description,
            author_id: updated.author_id,
            actor_id: actor.to_string(),
            actor_handle: actor_handle.to_string(),
            draft: updated.draft,
            reviewer_ids: after.iter().map(|r| r.user_id.clone()).collect(),
            added_reviewer_ids: added,
        };
        webhook_source::emit(&self.bus, tx, &reviewevents::UPDATED, &event)
            .await
            .map_err(internal)?;
        Ok(after)
    }

    /// The author of `comment_id` when it is a top-level comment of `merge_request_id`, else
    /// [`NO_THREAD`] or [`REPLY_IS_NOT_A_THREAD`].
    pub(crate) async fn check_thread_root(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        merge_request_id: &str,
        comment_id: &str,
    ) -> Result<String, Error> {
        match self
            .store
            .is_reply_tx(tx, merge_request_id, comment_id)
            .await
            .map_err(internal)?
        {
            None => Err(Error::invalid(NO_THREAD)),
            Some((true, _)) => Err(Error::invalid(REPLY_IS_NOT_A_THREAD)),
            Some((false, author_id)) => Ok(author_id),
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
        self.store
            .lock_repository_tx(&mut tx, repository)
            .await
            .map_err(internal)?;
        match self
            .store
            .repository_tombstone_tx(&mut tx, repository)
            .await
            .map_err(internal)?
        {
            Some((true, false)) => return Err(Error::not_found(NO_REPOSITORY)),
            Some(_) => return Err(Error::unavailable(REPOSITORY_PURGING)),
            None => {}
        }
        if self
            .store
            .registration_generation(&mut *tx, repository)
            .await
            .map_err(internal)?
            != generation
        {
            return Err(Error::unavailable(REPOSITORY_PURGING));
        }
        Ok(tx)
    }

    /// Inserts `new` with its `reviewers` in a transaction [`Service::begin_open`] opened, queues its
    /// source re-check and a check that the source branch, named `source_name` when it was read, still
    /// exists, and emits `review.opened`. An open merge request between the same branches
    /// is Conflict [`OPEN_EXISTS`].
    pub(crate) async fn insert_opened(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        new: &NewMergeRequest<'_>,
        source_name: &str,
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
        // Nor did a deletion delivered then queue a check for it.
        self.store
            .queue_source_check_tx(tx, new.repository, new.source_branch, source_name, CheckFor::Push)
            .await
            .map_err(internal)?;
        self.store
            .insert_timeline_tx(
                tx,
                &merge_request.id,
                TIMELINE_OPENED,
                Some(new.author_id),
                new.author_handle,
                "",
            )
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
        webhook_source::emit(&self.bus, tx, &reviewevents::OPENED, &event)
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
