use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use accountsapi::{Directory, MAX_HANDLE_BYTES};
use async_trait::async_trait;
use authzapi::{AuthzQuery, Principal, PrincipalKind};
use base64::Engine;
use bus::{AnyTx, Bus};
use loreapi::Revisions;
use opsapi::{Error, Identity, Status};
use reviewapi::{
    MergeRequest, MergeRequestPage, MergeRequestView, Player, ReviewComment, Reviewer, ViewedFilePage,
    DEFAULT_PAGE_LIMIT, LORE_ID_LEN, MAX_CURSOR_BYTES, MAX_DESCRIPTION_BYTES, MAX_ID_BYTES, MAX_LABELS,
    MAX_LABEL_BYTES, MAX_PAGE_LIMIT, MAX_REVIEWERS, MAX_TITLE_BYTES, REVIEWER_APPROVED, STATE_CLOSED,
    STATE_MERGED, STATE_OPEN,
};
use sqlx::PgPool;

use crate::internal;
use crate::store::{is_unique_violation, NewMergeRequest, Position, Store};

/// lore's authz kind and the action every review op needs on its repository
/// (`modules/lore/src/catalog.rs` declares both).
pub(crate) const AUTHZ_KIND: &str = "lore";
pub(crate) const READ_ACTION: &str = "read";

/// The one answer for a merge request that does not exist and one the caller cannot read.
pub(crate) const NO_MERGE_REQUEST: &str = "merge request not found";

/// What `list` and `create` answer for a repository the caller cannot read.
pub(crate) const NO_REPOSITORY: &str = "repository not found";

pub(crate) const UNKNOWN_REVIEWER: &str = "no player with that reviewer handle";

pub(crate) const OPEN_EXISTS: &str = "an open merge request already exists for this source and target";

pub(crate) const MALFORMED_CURSOR: &str = "cursor is malformed";

/// The largest cursor position: 9999-12-31T23:59:59.999999Z in microseconds since the epoch.
/// A position outside `0..=MAX_CURSOR_MICROS` is malformed, so a forged cursor can never reach
/// Postgres as an out-of-range timestamp.
pub(crate) const MAX_CURSOR_MICROS: i64 = 253_402_300_799_999_999;

/// The ops later review steps implement.
pub(crate) const NOT_SERVED: &str = "review: this operation is not served yet";

const B64: base64::engine::general_purpose::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn is_lore_id(s: &str) -> bool {
    s.len() == LORE_ID_LEN && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_lore_id(field: &str, value: &str) -> Result<(), Error> {
    if is_lore_id(value) {
        Ok(())
    } else {
        Err(Error::invalid(format!("{field} must be {LORE_ID_LEN} lowercase hex characters")))
    }
}

pub(crate) fn is_uuid_text(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Over [`MAX_ID_BYTES`] is Invalid; any other id that is not one of ours is NotFound.
fn merge_request_id(id: &str) -> Result<String, Error> {
    if id.len() > MAX_ID_BYTES {
        return Err(Error::invalid(format!("merge request id exceeds {MAX_ID_BYTES} bytes")));
    }
    if !is_uuid_text(id) {
        return Err(Error::not_found(NO_MERGE_REQUEST));
    }
    Ok(id.to_ascii_lowercase())
}

/// `0` is the default and an over-ask is clamped; a negative limit is Invalid.
pub(crate) fn resolve_limit(limit: i64) -> Result<i64, Error> {
    if limit < 0 {
        return Err(Error::invalid("limit must not be negative"));
    }
    if limit == 0 {
        return Ok(DEFAULT_PAGE_LIMIT);
    }
    Ok(limit.min(MAX_PAGE_LIMIT))
}

/// base64url-no-pad over `"{micros}|{id}"`.
pub(crate) fn encode_cursor(position: &Position) -> String {
    B64.encode(format!("{}|{}", position.0, position.1))
}

/// Empty is the first page; anything malformed is Invalid, never a silent restart. The cap is
/// checked before decoding.
pub(crate) fn decode_cursor(cursor: &str) -> Result<Option<Position>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(Error::invalid(format!("cursor exceeds {MAX_CURSOR_BYTES} bytes")));
    }
    let raw = B64.decode(cursor).map_err(|_| Error::invalid(MALFORMED_CURSOR))?;
    let text = String::from_utf8(raw).map_err(|_| Error::invalid(MALFORMED_CURSOR))?;
    let (micros, id) = text.split_once('|').ok_or_else(|| Error::invalid(MALFORMED_CURSOR))?;
    let micros: i64 = micros.parse().map_err(|_| Error::invalid(MALFORMED_CURSOR))?;
    if !(0..=MAX_CURSOR_MICROS).contains(&micros) || !is_uuid_text(id) {
        return Err(Error::invalid(MALFORMED_CURSOR));
    }
    Ok(Some((micros, id.to_string())))
}

/// `limit + 1` rows were asked for: a full extra row means another page follows.
fn page<T>(mut rows: Vec<(T, Position)>, limit: i64) -> (Vec<T>, String) {
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next = match rows.last() {
        Some((_, position)) if more => encode_cursor(position),
        _ => String::new(),
    };
    (rows.into_iter().map(|(item, _)| item).collect(), next)
}

fn check_create_bounds(title: &str, description: &str, draft: i64, labels: &[String], reviewers: &[String]) -> Result<(), Error> {
    if title.is_empty() || title.len() > MAX_TITLE_BYTES {
        return Err(Error::invalid(format!("title must be 1 to {MAX_TITLE_BYTES} bytes")));
    }
    if description.len() > MAX_DESCRIPTION_BYTES {
        return Err(Error::invalid(format!("description exceeds {MAX_DESCRIPTION_BYTES} bytes")));
    }
    if draft != 0 && draft != 1 {
        return Err(Error::invalid("draft must be 0 or 1"));
    }
    if labels.len() > MAX_LABELS {
        return Err(Error::invalid(format!("at most {MAX_LABELS} labels")));
    }
    let mut seen = HashSet::new();
    for label in labels {
        if label.is_empty() || label.len() > MAX_LABEL_BYTES {
            return Err(Error::invalid(format!("a label must be 1 to {MAX_LABEL_BYTES} bytes")));
        }
        if !seen.insert(label.as_str()) {
            return Err(Error::invalid("a label is repeated"));
        }
    }
    if reviewers.len() > MAX_REVIEWERS {
        return Err(Error::invalid(format!("at most {MAX_REVIEWERS} reviewers")));
    }
    if reviewers.iter().any(|h| h.len() > MAX_HANDLE_BYTES) {
        return Err(Error::invalid(format!("a reviewer handle exceeds {MAX_HANDLE_BYTES} bytes")));
    }
    Ok(())
}

/// An undeclared kind (lore has not declared `lore` with authz yet) is Unavailable like an
/// unreachable authz; every other error passes through.
fn authz_error(e: Error) -> Error {
    if e.status == Status::NotFound {
        Error::unavailable(format!("authz: {}", e.msg))
    } else {
        e
    }
}

fn directory_unavailable(e: Error) -> Error {
    Error::unavailable(format!("player directory unavailable: {}", e.msg))
}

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

    fn revisions(&self) -> &Arc<dyn Revisions> {
        self.revisions.get().expect("review.init must resolve lore before any op")
    }

    fn directory(&self) -> &Arc<dyn Directory> {
        self.directory.get().expect("review.init must resolve the accounts directory before any op")
    }

    fn caller(identity: &Identity) -> Result<String, Error> {
        identity
            .player_id()
            .map(str::to_string)
            .ok_or_else(|| Error::invalid("missing player identity"))
    }

    /// Whether `caller` holds `read` on `repository`, globally or on the repository.
    async fn may_read(&self, caller: &str, repository: &str) -> Result<bool, Error> {
        let principal = Principal { kind: PrincipalKind::User, id: caller.to_string() };
        let held = self
            .query()
            .actions(principal, AUTHZ_KIND.into(), Some(repository.to_string()))
            .await
            .map_err(authz_error)?;
        Ok(held.global.iter().chain(&held.resource).any(|action| action == READ_ACTION))
    }

    /// The reviewers' `(player_id, handle)` in the order named. An unknown handle, the author's
    /// own, or one player named twice is Invalid.
    async fn resolve_reviewers(&self, author: &str, handles: &[String]) -> Result<Vec<(String, String)>, Error> {
        let lookups = handles.iter().map(|h| self.directory().find_by_handle(h.clone()));
        let found = futures::future::try_join_all(lookups).await.map_err(directory_unavailable)?;
        let mut seen = HashSet::new();
        let mut reviewers = Vec::with_capacity(found.len());
        for summary in found {
            let summary = summary.ok_or_else(|| Error::invalid(UNKNOWN_REVIEWER))?;
            if summary.player_id.eq_ignore_ascii_case(author) {
                return Err(Error::invalid("the author cannot be a reviewer"));
            }
            if !seen.insert(summary.player_id.to_ascii_lowercase()) {
                return Err(Error::invalid("a reviewer is named twice"));
            }
            reviewers.push((summary.player_id, summary.handle));
        }
        Ok(reviewers)
    }

    async fn handle_of(&self, player_id: &str) -> Result<String, Error> {
        let summaries = self
            .directory()
            .players_by_id(vec![player_id.to_string()])
            .await
            .map_err(directory_unavailable)?;
        Ok(summaries
            .into_iter()
            .find(|s| s.player_id.eq_ignore_ascii_case(player_id))
            .map(|s| s.handle)
            .unwrap_or_default())
    }
}

#[async_trait]
impl Player for Service {
    async fn list(
        &self,
        identity: Identity,
        repository: String,
        state: String,
        cursor: String,
        limit: i64,
    ) -> Result<MergeRequestPage, Error> {
        let caller = Self::caller(&identity)?;
        check_lore_id("repository", &repository)?;
        let state = match state.as_str() {
            "" => None,
            STATE_OPEN | STATE_CLOSED | STATE_MERGED => Some(state.as_str()),
            _ => return Err(Error::invalid("state must be open, closed, merged or empty")),
        };
        let before = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        if !self.may_read(&caller, &repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        let rows = self
            .store
            .list(&repository, state, before.as_ref(), limit + 1)
            .await
            .map_err(internal)?;
        let (items, next_cursor) = page(rows, limit);
        Ok(MergeRequestPage { items, next_cursor })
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
        let Some(merge_request) = self.store.merge_request(&id).await.map_err(internal)? else {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        };
        if !self.may_read(&caller, &merge_request.repository).await? {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        }
        let reviewers = self.store.reviewers(&id).await.map_err(internal)?;
        let approvals = reviewers.iter().filter(|r| r.state == REVIEWER_APPROVED).count() as i64;
        let rows = self.store.comments(&id, after.as_ref(), limit + 1).await.map_err(internal)?;
        let (comments, next_cursor) = page(rows, limit);
        Ok(MergeRequestView { merge_request, reviewers, approvals, comments, next_cursor })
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
        if !self.may_read(&caller, &repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        let reviewers = self.resolve_reviewers(&caller, &reviewers).await?;
        let author_handle = self.handle_of(&caller).await?;
        let source = self.revisions().branch_head(repository.clone(), source_branch.clone()).await?;
        let target = self.revisions().branch_head(repository.clone(), target_branch.clone()).await?;

        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        self.store.lock_repository_tx(&mut tx, &repository).await.map_err(internal)?;
        if self.store.repository_purged_tx(&mut tx, &repository).await.map_err(internal)? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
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
        let merge_request = match self.store.insert_merge_request_tx(&mut tx, &new).await {
            Ok(mr) => mr,
            Err(e) if is_unique_violation(&e) => return Err(Error::conflict(OPEN_EXISTS)),
            Err(e) => return Err(internal(e)),
        };
        self.store
            .insert_reviewers_tx(&mut tx, &merge_request.id, &reviewers)
            .await
            .map_err(internal)?;
        let event = reviewevents::Opened {
            merge_request_id: merge_request.id.clone(),
            repository: merge_request.repository.clone(),
            source_branch: merge_request.source_branch.clone(),
            target_branch: merge_request.target_branch.clone(),
            title: merge_request.title.clone(),
            author_id: caller,
            author_handle,
            draft: merge_request.draft,
            reviewer_ids: reviewers.into_iter().map(|(id, _)| id).collect(),
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &reviewevents::OPENED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(merge_request)
    }

    async fn ready(&self, _identity: Identity, _merge_request_id: String) -> Result<MergeRequest, Error> {
        Err(Error::unavailable(NOT_SERVED))
    }

    async fn set_reviewers(&self, _identity: Identity, _merge_request_id: String, _reviewers: Vec<String>)
        -> Result<Vec<Reviewer>, Error> {
        Err(Error::unavailable(NOT_SERVED))
    }

    async fn comment(
        &self,
        _identity: Identity,
        _merge_request_id: String,
        _body: String,
        _file: String,
        _line: i64,
        _revision: String,
        _thread_root: String,
    ) -> Result<ReviewComment, Error> {
        Err(Error::unavailable(NOT_SERVED))
    }

    async fn resolve(&self, _identity: Identity, _merge_request_id: String, _comment_id: String) -> Result<(), Error> {
        Err(Error::unavailable(NOT_SERVED))
    }

    async fn review(&self, _identity: Identity, _merge_request_id: String, _verdict: String, _body: String)
        -> Result<Reviewer, Error> {
        Err(Error::unavailable(NOT_SERVED))
    }

    async fn viewed(
        &self,
        _identity: Identity,
        _merge_request_id: String,
        _file: String,
        _revision: String,
        _viewed: i64,
    ) -> Result<(), Error> {
        Err(Error::unavailable(NOT_SERVED))
    }

    async fn viewed_files(&self, _identity: Identity, _merge_request_id: String, _cursor: String, _limit: i64)
        -> Result<ViewedFilePage, Error> {
        Err(Error::unavailable(NOT_SERVED))
    }

    async fn close(&self, _identity: Identity, _merge_request_id: String) -> Result<MergeRequest, Error> {
        Err(Error::unavailable(NOT_SERVED))
    }

    async fn reopen(&self, _identity: Identity, _merge_request_id: String) -> Result<MergeRequest, Error> {
        Err(Error::unavailable(NOT_SERVED))
    }
}
