use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use accountsapi::{Directory, MAX_HANDLE_BYTES};
use async_trait::async_trait;
use authzapi::{AuthzQuery, Principal, PrincipalKind, Resources};
use base64::Engine;
use bus::{AnyTx, Bus};
use loreapi::{Revisions, AUTHZ_KIND, READ_ACTION};
use opsapi::{Error, Identity, Status};
use reviewapi::{
    MergeRequest, MergeRequestPage, MergeRequestView, Player, ReviewComment, Reviewer, ViewedFilePage,
    DEFAULT_PAGE_LIMIT, LORE_ID_LEN, MAX_BODY_BYTES, MAX_CURSOR_BYTES, MAX_DESCRIPTION_BYTES, MAX_FILE_BYTES,
    MAX_ID_BYTES, MAX_LABELS, MAX_LABEL_BYTES, MAX_PAGE_LIMIT, MAX_REVIEWERS, MAX_TITLE_BYTES,
    MAX_VIEWED_CURSOR_BYTES, MAX_VIEWED_FILES, REVIEWER_APPROVED, REVIEWER_CHANGES_REQUESTED, REVISION_LEN,
    SIDE_NEW, SIDE_OLD, STATE_CLOSED, STATE_MERGED, STATE_OPEN, VERDICT_APPROVE, VERDICT_REQUEST_CHANGES,
};
use sqlx::{PgPool, Postgres, Transaction};

use crate::internal;
use crate::store::{is_unique_violation, ListFilter, NewComment, NewMergeRequest, Position, Store};

/// The one answer for a merge request that does not exist and one the caller cannot read.
pub(crate) const NO_MERGE_REQUEST: &str = "merge request not found";

/// What `list` and `create` answer for a repository the caller cannot read.
pub(crate) const NO_REPOSITORY: &str = "repository not found";

/// What `create` answers past the read check while the repository's purge is pending or its
/// tombstone is marked to clear, or once the repository was unregistered after its read check.
pub(crate) const REPOSITORY_PURGING: &str = "the repository is being removed; retry later";

/// What `create` and `set_reviewers` answer for a reviewer handle that names no player or one
/// who may not read the repository (Invalid).
pub(crate) const UNKNOWN_REVIEWER: &str = "no player with that reviewer handle";

/// At most this many distinct handles of one body are resolved as mentions; the rest are ignored.
pub(crate) const MAX_MENTIONS: usize = 10;

pub(crate) const OPEN_EXISTS: &str = "an open merge request already exists for this source and target";

pub(crate) const MALFORMED_CURSOR: &str = "cursor is malformed";

/// What a write on a closed or merged merge request answers (Conflict).
pub(crate) const NOT_OPEN: &str = "merge request is not open";

/// What `comment` and `resolve` answer for a comment id that names no comment of this merge
/// request, whether it names another merge request's or none.
pub(crate) const NO_THREAD: &str = "no comment with that id in this merge request";

pub(crate) const REPLY_IS_NOT_A_THREAD: &str = "a reply does not start a thread";

pub(crate) const VIEWED_FULL: &str = "too many files marked viewed on this merge request";

/// The largest cursor position: 9999-12-31T23:59:59.999999Z in microseconds since the epoch.
/// A position outside `0..=MAX_CURSOR_MICROS` is malformed, so a forged cursor can never reach
/// Postgres as an out-of-range timestamp.
pub(crate) const MAX_CURSOR_MICROS: i64 = 253_402_300_799_999_999;

/// What `ready` and `set_reviewers` answer a caller who may read the merge request but is not
/// its author (Forbidden).
pub(crate) const NOT_AUTHOR: &str = "only the author may change this merge request";

/// What `ready` answers for a merge request that is not a draft (Invalid).
pub(crate) const NOT_A_DRAFT: &str = "merge request is not a draft";

/// What `reopen` answers for an open merge request (Conflict).
pub(crate) const NOT_CLOSED: &str = "merge request is not closed";

/// What `reopen` answers for a merged merge request (Conflict).
pub(crate) const MERGED_IS_FINAL: &str = "a merged merge request cannot be reopened";

const B64: base64::engine::general_purpose::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_lore_id(field: &str, value: &str) -> Result<(), Error> {
    if is_hex(value, LORE_ID_LEN) {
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

fn check_revision(value: &str) -> Result<(), Error> {
    if is_hex(value, REVISION_LEN) {
        Ok(())
    } else {
        Err(Error::invalid(format!("revision must be {REVISION_LEN} lowercase hex characters")))
    }
}

/// PostgreSQL text cannot hold a NUL, so one would come back Internal from the write.
fn refuse_nul(field: &str, value: &str) -> Result<(), Error> {
    if value.contains('\0') {
        Err(Error::invalid(format!("{field} must not contain a NUL byte")))
    } else {
        Ok(())
    }
}

fn check_text(field: &str, value: &str, max: usize, required: bool) -> Result<(), Error> {
    if required && value.is_empty() {
        return Err(Error::invalid(format!("{field} must not be empty")));
    }
    if value.len() > max {
        return Err(Error::invalid(format!("{field} exceeds {max} bytes")));
    }
    refuse_nul(field, value)
}

/// The message of the Invalid an id over [`MAX_ID_BYTES`] gets.
pub(crate) fn id_over_cap(field: &str) -> String {
    format!("{field} exceeds {MAX_ID_BYTES} bytes")
}

/// Over [`MAX_ID_BYTES`] is Invalid; any other id that is not one of ours is NotFound.
fn merge_request_id(id: &str) -> Result<String, Error> {
    if id.len() > MAX_ID_BYTES {
        return Err(Error::invalid(id_over_cap("merge request id")));
    }
    if !is_uuid_text(id) {
        return Err(Error::not_found(NO_MERGE_REQUEST));
    }
    Ok(id.to_ascii_lowercase())
}

/// Over [`MAX_ID_BYTES`] is Invalid with [`id_over_cap`]; any other id that is not uuid text is
/// [`NO_THREAD`].
fn comment_id(field: &str, id: &str) -> Result<String, Error> {
    if id.len() > MAX_ID_BYTES {
        return Err(Error::invalid(id_over_cap(field)));
    }
    if !is_uuid_text(id) {
        return Err(Error::invalid(NO_THREAD));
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

/// The message of the Invalid a cursor over its `cap` gets.
pub(crate) fn cursor_over_cap(cap: usize) -> String {
    format!("cursor exceeds {cap} bytes")
}

/// Empty is the first page; anything malformed is Invalid, never a silent restart. The cap is
/// checked before decoding.
pub(crate) fn decode_cursor(cursor: &str) -> Result<Option<Position>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(Error::invalid(cursor_over_cap(MAX_CURSOR_BYTES)));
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

/// base64url-no-pad over the file.
pub(crate) fn encode_file_cursor(file: &str) -> String {
    B64.encode(file)
}

/// Empty is the first page; the cap is checked before decoding, and a file no mark can hold is
/// malformed.
pub(crate) fn decode_file_cursor(cursor: &str) -> Result<Option<String>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    if cursor.len() > MAX_VIEWED_CURSOR_BYTES {
        return Err(Error::invalid(cursor_over_cap(MAX_VIEWED_CURSOR_BYTES)));
    }
    let raw = B64.decode(cursor).map_err(|_| Error::invalid(MALFORMED_CURSOR))?;
    let file = String::from_utf8(raw).map_err(|_| Error::invalid(MALFORMED_CURSOR))?;
    if file.is_empty() || file.len() > MAX_FILE_BYTES || file.contains('\0') {
        return Err(Error::invalid(MALFORMED_CURSOR));
    }
    Ok(Some(file))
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
    check_title_description(title, description)?;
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
        refuse_nul("a label", label)?;
        if !seen.insert(label.as_str()) {
            return Err(Error::invalid("a label is repeated"));
        }
    }
    check_reviewer_handles(reviewers)
}

/// The title and description `create` and `edit` admit.
fn check_title_description(title: &str, description: &str) -> Result<(), Error> {
    if title.is_empty() || title.len() > MAX_TITLE_BYTES {
        return Err(Error::invalid(format!("title must be 1 to {MAX_TITLE_BYTES} bytes")));
    }
    refuse_nul("title", title)?;
    check_text("description", description, MAX_DESCRIPTION_BYTES, false)
}

/// The list the author names in `create` and `set_reviewers`: at most [`MAX_REVIEWERS`]
/// handles, none longer than [`MAX_HANDLE_BYTES`] or holding a NUL. A reviewer who adds
/// themselves by `review` is not named, so it does not count against the cap.
fn check_reviewer_handles(reviewers: &[String]) -> Result<(), Error> {
    if reviewers.len() > MAX_REVIEWERS {
        return Err(Error::invalid(format!("at most {MAX_REVIEWERS} reviewers")));
    }
    if reviewers.iter().any(|h| h.len() > MAX_HANDLE_BYTES) {
        return Err(Error::invalid(format!("a reviewer handle exceeds {MAX_HANDLE_BYTES} bytes")));
    }
    reviewers.iter().try_for_each(|h| refuse_nul("a reviewer handle", h))
}

/// The distinct handles `body` mentions, first appearance first, at most [`MAX_MENTIONS`]. A mention
/// is `@` at the start, after whitespace or after one opening `(` `[` `{` `"` `'`, then a
/// whitespace-free run ending in `#` and four digits, at most [`MAX_HANDLE_BYTES`]; ASCII sentence
/// punctuation after the digits is not part of the handle. Handles differing only in case count once.
pub(crate) fn mentioned_handles(body: &str) -> Vec<&str> {
    const OPENERS: [char; 5] = ['(', '[', '{', '"', '\''];
    const CLOSERS: [char; 11] = ['.', ',', ';', ':', '!', '?', ')', ']', '}', '"', '\''];
    let mut seen = HashSet::new();
    body.split(char::is_whitespace)
        .filter_map(|run| run.strip_prefix(OPENERS).unwrap_or(run).strip_prefix('@'))
        .map(|handle| handle.trim_end_matches(CLOSERS))
        .filter(|handle| {
            let b = handle.as_bytes();
            b.len() > 5
                && b.len() <= MAX_HANDLE_BYTES
                && b[b.len() - 5] == b'#'
                && b[b.len() - 4..].iter().all(u8::is_ascii_digit)
        })
        .filter(|handle| seen.insert(handle.to_lowercase()))
        .take(MAX_MENTIONS)
        .collect()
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

    pub(crate) fn revisions(&self) -> &Arc<dyn Revisions> {
        self.revisions.get().expect("review.init must resolve lore before any op")
    }

    pub(crate) fn directory(&self) -> &Arc<dyn Directory> {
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

    /// The reviewers' `(player_id, handle)` in the order named. An unknown handle, a player who
    /// may not read `repository`, the author's own, or one player named twice is Invalid.
    async fn resolve_reviewers(&self, author: &str, repository: &str, handles: &[String])
        -> Result<Vec<(String, String)>, Error> {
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
        let reads = futures::future::try_join_all(reviewers.iter().map(|(id, _)| self.may_read(id, repository))).await?;
        if reads.contains(&false) {
            return Err(Error::invalid(UNKNOWN_REVIEWER));
        }
        Ok(reviewers)
    }

    /// The players `body` mentions who may read `repository`, in mention order; an unknown handle,
    /// the actor's own and a repeated player are left out. A body without a mention calls nobody.
    /// The player-id dedup is the authority for "once": the directory folds handle case its own way
    /// (Postgres `lower`), not like `str::to_lowercase`, so two distinct handles can name one player.
    async fn resolve_mentions(&self, actor: &str, repository: &str, body: &str) -> Result<Vec<String>, Error> {
        let handles = mentioned_handles(body);
        if handles.is_empty() {
            return Ok(Vec::new());
        }
        let lookups = handles.into_iter().map(|h| self.directory().find_by_handle(h.to_string()));
        let found = futures::future::try_join_all(lookups).await.map_err(directory_unavailable)?;
        let mut seen = HashSet::new();
        let players: Vec<String> = found
            .into_iter()
            .flatten()
            .map(|summary| summary.player_id)
            .filter(|id| !id.eq_ignore_ascii_case(actor) && seen.insert(id.to_ascii_lowercase()))
            .collect();
        let reads = futures::future::try_join_all(players.iter().map(|id| self.may_read(id, repository))).await?;
        Ok(players.into_iter().zip(reads).filter_map(|(id, read)| read.then_some(id)).collect())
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

    /// Takes the locks of `writer`, the player a row is stored for, and of the `named` reviewers,
    /// before any repository lock. A purged writer is NotFound `gone`; a purged named player is
    /// Invalid like an unknown handle.
    async fn lock_players(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        writer: Option<&str>,
        named: &[&str],
        gone: &'static str,
    ) -> Result<(), Error> {
        let players: Vec<&str> = writer.into_iter().chain(named.iter().copied()).collect();
        if players.is_empty() {
            return Ok(());
        }
        let purged = self.store.lock_players_tx(tx, &players).await.map_err(internal)?;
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

    /// A write on a merge request in state `required`: the players' locks (see
    /// [`Service::lock_players`]), the repository's lock and tombstone, then the merge request's row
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
        self.lock_players(&mut tx, writer, named, NO_MERGE_REQUEST).await?;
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
            STATE_OPEN | STATE_CLOSED | STATE_MERGED => Some(state.as_str()),
            _ => return Err(Error::invalid("state must be open, closed, merged or empty")),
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
        let generation = self.store.registration_generation(&self.store.pool, &repository).await.map_err(internal)?;
        if !self.may_read(&caller, &repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        let reviewers = self.resolve_reviewers(&caller, &repository, &reviewers).await?;
        let author_handle = self.handle_of(&caller).await?;
        let source = self.revisions().branch_head(repository.clone(), source_branch.clone()).await?;
        let target = self.revisions().branch_head(repository.clone(), target_branch.clone()).await?;

        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let named: Vec<&str> = reviewers.iter().map(|(player_id, _)| player_id.as_str()).collect();
        self.lock_players(&mut tx, Some(&caller), &named, NO_REPOSITORY).await?;
        self.store.lock_repository_tx(&mut tx, &repository).await.map_err(internal)?;
        match self.store.repository_tombstone_tx(&mut tx, &repository).await.map_err(internal)? {
            Some((true, false)) => return Err(Error::not_found(NO_REPOSITORY)),
            Some(_) => return Err(Error::unavailable(REPOSITORY_PURGING)),
            None => {}
        }
        if self.store.registration_generation(&mut *tx, &repository).await.map_err(internal)? != generation {
            return Err(Error::unavailable(REPOSITORY_PURGING));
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
        // A push delivered between the head read above and this insert moved no merge request.
        self.store
            .queue_source_recheck_tx(&mut tx, &merge_request)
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
            change: reviewevents::CHANGE_READY.to_string(),
            repository: ready.repository.clone(),
            title: ready.title.clone(),
            author_id: ready.author_id.clone(),
            actor_id: caller,
            actor_handle,
            draft: ready.draft,
            reviewer_ids: reviewers.into_iter().map(|r| r.player_id).collect(),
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
            change: reviewevents::CHANGE_EDITED.to_string(),
            repository: edited.repository.clone(),
            title: edited.title.clone(),
            author_id: edited.author_id.clone(),
            actor_id: caller,
            actor_handle,
            draft: edited.draft,
            reviewer_ids: reviewers.into_iter().map(|r| r.player_id).collect(),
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

        let reviewer_ids: Vec<&str> = named.iter().map(|(player_id, _)| player_id.as_str()).collect();
        let mut tx = self.begin_write(&merge_request, Some(&caller), &reviewer_ids).await?;
        let before = self.store.reviewers_tx(&mut tx, &id).await.map_err(internal)?;
        let before_ids: HashSet<&str> = before.iter().map(|r| r.player_id.as_str()).collect();
        let named_ids: HashSet<&str> = named.iter().map(|(player_id, _)| player_id.as_str()).collect();
        if before_ids == named_ids {
            return Ok(before);
        }
        let added_reviewer_ids = named
            .iter()
            .filter(|(player_id, _)| !before_ids.contains(player_id.as_str()))
            .map(|(player_id, _)| player_id.clone())
            .collect();
        self.store.replace_reviewers_tx(&mut tx, &id, &named).await.map_err(internal)?;
        let updated = self.store.touch_tx(&mut tx, &id).await.map_err(internal)?;
        let after = self.store.reviewers_tx(&mut tx, &id).await.map_err(internal)?;
        let event = reviewevents::Updated {
            merge_request_id: id,
            change: reviewevents::CHANGE_REVIEWERS.to_string(),
            repository: updated.repository,
            title: updated.title,
            author_id: updated.author_id,
            actor_id: caller,
            actor_handle,
            draft: updated.draft,
            reviewer_ids: after.iter().map(|r| r.player_id.clone()).collect(),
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

    async fn review(&self, identity: Identity, merge_request_id: String, verdict: String, body: String)
        -> Result<Reviewer, Error> {
        let caller = Self::caller(&identity)?;
        let id = self::merge_request_id(&merge_request_id)?;
        let state = match verdict.as_str() {
            VERDICT_APPROVE => REVIEWER_APPROVED,
            VERDICT_REQUEST_CHANGES => REVIEWER_CHANGES_REQUESTED,
            _ => return Err(Error::invalid("verdict must be approve or request_changes")),
        };
        check_text("body", &body, MAX_BODY_BYTES, false)?;
        let merge_request = self.readable(&caller, &id).await?;
        if merge_request.author_id.eq_ignore_ascii_case(&caller) {
            return Err(Error::invalid("the author cannot review their own merge request"));
        }
        let actor_handle = self.handle_of(&caller).await?;
        let mentioned_ids = self.resolve_mentions(&caller, &merge_request.repository, &body).await?;

        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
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
        let reviewer = self
            .store
            .set_reviewer_state_tx(&mut tx, &id, &caller, &actor_handle, state)
            .await
            .map_err(internal)?;
        let event = reviewevents::Reviewed {
            merge_request_id: id,
            repository: merge_request.repository,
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
            Err(e) if is_unique_violation(&e) => return Err(Error::conflict(OPEN_EXISTS)),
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
}
