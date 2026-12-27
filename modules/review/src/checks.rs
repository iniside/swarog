//! The input checks, paging cursors and error texts the review ops share.

use std::collections::HashSet;

use accountsapi::MAX_HANDLE_BYTES;
use base64::Engine;
use opsapi::{Error, Status};
use reviewapi::{
    DEFAULT_PAGE_LIMIT, LORE_ID_LEN, MAX_ACTIVITY_LIMIT, MAX_AGENT_TYPE_BYTES, MAX_BODY_BYTES, MAX_CURSOR_BYTES,
    MAX_DESCRIPTION_BYTES, MAX_DRAFT_COMMENTS, MAX_FILE_BYTES, MAX_ID_BYTES, MAX_LABELS, MAX_LABEL_BYTES,
    MAX_MERGE_REVISIONS, MAX_MODEL_BYTES, MAX_PAGE_LIMIT, MAX_REVIEWERS, MAX_REVISION_COMMENTS_LIMIT,
    MAX_TIMELINE_LIMIT, MAX_TITLE_BYTES, MAX_VIEWED_CURSOR_BYTES, REVISION_LEN, SIDE_NEW, SIDE_OLD,
};

use crate::store::Position;

/// The one answer for a merge request that does not exist and one the caller cannot read.
pub(crate) const NO_MERGE_REQUEST: &str = "merge request not found";

/// What `list`, `create`, `rules` and `set_rules` answer for a repository the caller cannot read.
pub(crate) const NO_REPOSITORY: &str = "repository not found";

/// What `create` answers past the read check while the repository's purge is pending or its
/// tombstone is marked to clear, or once the repository was unregistered after its read check.
pub(crate) const REPOSITORY_PURGING: &str = "the repository is being removed; retry later";

/// What `create` and `set_reviewers` answer for a reviewer handle that names no user or one
/// who may not read the repository (Invalid).
pub(crate) const UNKNOWN_REVIEWER: &str = "no user with that reviewer handle";

/// At most this many distinct handles of one body are resolved as mentions; the rest are ignored.
pub(crate) const MAX_MENTIONS: usize = 10;

pub(crate) const OPEN_EXISTS: &str = "an open merge request already exists for this source and target";

pub(crate) const MALFORMED_CURSOR: &str = "cursor is malformed";

/// What a write on a closed or merged merge request answers (Conflict).
pub(crate) const NOT_OPEN: &str = "merge request is not open";

/// What closing a merge request, or merging it once more, answers while a merge of it is under way (Conflict).
pub(crate) const MERGE_RUNNING: &str = "a merge is running";

/// What `merge_now` answers when the source head is another than the caller saw (Conflict).
pub(crate) const MERGE_HEAD_MOVED: &str = "the merge request moved on; reload it before you merge";

/// What `merge_now` answers an agent (Forbidden).
pub(crate) const AGENT_MAY_NOT_MERGE: &str = "an agent may not merge in the portal";

/// What `update_branch` answers an agent (Forbidden).
pub(crate) const AGENT_MAY_NOT_UPDATE: &str = "an agent may not update a branch in the portal";

/// What `propose_change` answers an agent (Forbidden).
pub(crate) const AGENT_MAY_NOT_CHANGE: &str = "an agent may not change files in the portal";

/// What `update_branch` answers when the source branch was deleted (Conflict).
pub(crate) const NO_SOURCE_TO_UPDATE: &str = "the source branch was deleted, so it cannot be updated";

/// What `merge_now` answers when the target's history could not be read as far as needed to rule out that an earlier
/// merge is in it (Conflict).
pub(crate) const EARLIER_MERGE_UNKNOWN: &str = "an earlier merge of this request may be in the target branch, whose \
     history is too long to tell; if its changes are there close the merge request, else merge in a working copy";

/// What `comment` and `resolve` answer for a comment id that names no comment of this merge
/// request, whether it names another merge request's or none.
pub(crate) const NO_THREAD: &str = "no comment with that id in this merge request";

/// What the draft ops answer for an id that is not a draft of the caller's on this merge request (NotFound):
/// the same for another user's draft and for none.
pub(crate) const NO_DRAFT: &str = "no draft with that id";

/// What `save_draft` answers for a new draft past [`reviewapi::MAX_DRAFT_COMMENTS`] (Conflict).
pub(crate) const DRAFTS_FULL: &str = "too many unsent draft comments on this merge request";

/// What `review` answers when a draft it names is not the caller's on this merge request, is gone or was edited
/// while the review was sent (Conflict): one answer, so another user's draft is like none.
pub(crate) const DRAFTS_MOVED: &str = "a draft comment changed or is gone; reload your drafts";

/// What `review` answers for a draft id given twice (Invalid).
pub(crate) const DRAFT_NAMED_TWICE: &str = "a draft is named twice";

/// What `review` answers for the verdict `comment` with neither a body nor a draft (Invalid).
pub(crate) const NOTHING_TO_SEND: &str = "a review without a verdict needs a body or a draft";

/// What `review` answers when the mentions could not be looked up in time (Unavailable).
pub(crate) const MENTIONS_UNREAD: &str = "the mentioned users could not be looked up; nothing was sent";

pub(crate) const NO_REVISION_THREAD: &str = "no comment with that id on this revision";

pub(crate) const REPLY_IS_NOT_A_THREAD: &str = "a reply does not start a thread";

pub(crate) const VIEWED_FULL: &str = "too many files marked viewed on this merge request";

/// The largest cursor position: 9999-12-31T23:59:59.999999Z in microseconds since the epoch.
/// A position outside `0..=MAX_CURSOR_MICROS` is malformed, so a forged cursor can never reach
/// Postgres as an out-of-range timestamp.
pub(crate) const MAX_CURSOR_MICROS: i64 = 253_402_300_799_999_999;

/// What `ready`, `set_reviewers` and `ask_owners` answer a caller who may read the merge request but is not
/// its author (Forbidden).
pub(crate) const NOT_AUTHOR: &str = "only the author may change this merge request";

/// The answer to a reader of the repository who lacks `write` there.
pub(crate) const NOT_WRITER: &str = "only a user who may write to the repository may do this";
pub(crate) const NOT_REVIEWER: &str = "only a user who may write to or review on the repository may do this";

/// What `ready` answers for a merge request that is not a draft (Invalid).
pub(crate) const NOT_A_DRAFT: &str = "merge request is not a draft";

/// What `review` answers when the head the reviewer saw is no longer the source head (Conflict).
pub(crate) const HEAD_MOVED: &str = "the merge request moved on; review the new head";

/// What `set_rules` answers a reader who holds neither lorehub `admin` nor `owner` (Forbidden).
pub(crate) const MAY_NOT_SET_RULES: &str = "only a repository admin or owner may change its merge rules";

/// What `set_rules` answers when the stored rules moved past the revision it was given (Conflict).
pub(crate) const RULES_MOVED: &str = "the merge rules changed; reload them";

/// What `set_required_checks` answers a reader who holds neither lorehub `admin` nor `owner` (Forbidden).
pub(crate) const MAY_NOT_SET_CHECKS: &str = "only a repository admin or owner may change its required checks";

/// What `set_required_checks` answers when the stored list moved past the revision it was given (Conflict).
pub(crate) const CHECKS_MOVED: &str = "the required checks changed; reload them";

/// What `set_branch_cleanup` answers a reader who holds neither lorehub `admin` nor `owner` (Forbidden).
pub(crate) const MAY_NOT_SET_CLEANUP: &str = "only a repository admin or owner may change its branch cleanup";

/// What `set_branch_cleanup` answers when the stored rule moved past the revision it was given (Conflict).
pub(crate) const CLEANUP_MOVED: &str = "the branch cleanup rule changed; reload it";

/// What `set_branch_approvals` answers a reader who holds neither lorehub `admin` nor `owner` (Forbidden).
pub(crate) const MAY_NOT_SET_APPROVALS: &str =
    "only a repository admin or owner may change the approvals of its branches";

/// What `set_branch_approvals` answers when the stored list moved past the revision it was given (Conflict).
pub(crate) const APPROVALS_MOVED: &str = "the approvals of the branches changed; reload them";

/// What `set_branch_approvals` answers for an added branch that does not exist, before its id (Invalid).
pub(crate) const NO_SUCH_BRANCH: &str = "no branch with the id";

/// What `set_branch_approvals` answers for a branch id given twice (Invalid).
pub(crate) const BRANCH_NAMED_TWICE: &str = "a branch is named twice";

/// What `set_branch_approvals` answers when lorehub did not say whether an added branch exists (Unavailable).
pub(crate) const BRANCHES_UNREADABLE: &str = "the branches could not be read; nothing was changed";

/// What `set_path_owners` answers a reader who holds neither lorehub `admin` nor `owner` (Forbidden).
pub(crate) const MAY_NOT_SET_OWNERS: &str = "only a repository admin or owner may change its code owners";

/// What `ask_owners` answers while it is not known which rules the changed files touch (Conflict).
pub(crate) const OWNERS_NOT_KNOWN: &str =
    "the changed files are not read yet, so the code owners are not known; try again later";

/// What `ask_owners` answers when the rules to ask for changed during the call (Conflict).
pub(crate) const REQUEST_MOVED: &str = "the merge request or its code owners changed; reload them";

/// What `set_path_owners` answers when the stored list moved past the revision it was given (Conflict).
pub(crate) const OWNERS_MOVED: &str = "the code owners changed; reload them";

/// What `set_path_owners` answers for a wildcard of the pattern syntax that a rule may not use (Invalid).
pub(crate) const NOT_A_WILDCARD: &str = "? [ ] { } are not allowed in a pattern; use * and **";

/// What `set_path_owners` answers for a pattern that differs from an earlier one at most in case (Invalid).
pub(crate) const PATTERN_REPEATED: &str = "the pattern is there twice; upper and lower case do not matter";

/// What `set_path_owners` answers for patterns that compile one by one but not together (Invalid).
pub(crate) const PATTERNS_TOO_LARGE: &str = "the patterns are too large together";

/// What `set_path_owners` answers for a rule without owners that the stored list does not have (Invalid).
pub(crate) const NO_OWNER: &str = "a rule needs an owner";

/// What `set_path_owners` answers for a handle of no user or of a deleted one, before the handle (Invalid).
pub(crate) const NO_SUCH_OWNER: &str = "no user with the handle";

/// What `set_path_owners` answers for an added owner without the right to review, after the handle (Invalid).
pub(crate) const MAY_NOT_REVIEW: &str = "may not review this repository";

/// What `set_path_owners` answers for an owner given twice in one rule, after the handle (Invalid).
pub(crate) const NAMED_TWICE: &str = "is named twice";

/// What `set_path_owners` answers when the owners could not be read in time (Unavailable).
pub(crate) const OWNERS_UNREADABLE: &str = "the code owners could not be looked up in time; retry later";

/// What `reopen` answers when the source branch was deleted (Conflict).
pub(crate) const SOURCE_DELETED: &str = "the source branch was deleted; bring it back before you reopen";

/// What `report_status` answers for a new context on a revision that holds the most it may (Conflict).
pub(crate) const REVISION_FULL: &str = "too many different checks reported on this revision";

/// What `report_status` answers when the repository is at its cap and no status can go (Conflict).
pub(crate) const REPOSITORY_FULL: &str = "the repository holds too many build statuses on open merge requests";

/// What `override_review` answers when the repository's rules turn overrides off (Forbidden).
pub(crate) const OVERRIDE_NOT_ALLOWED: &str = "this repository does not allow merging despite changes requested";

/// What `override_review` answers when the head it was given is no longer the source head (Conflict).
pub(crate) const OVERRIDE_HEAD_MOVED: &str = "the merge request moved on; override at the new head";

/// What `override_review` answers for a draft (Invalid).
pub(crate) const OVERRIDE_OF_DRAFT: &str = "a draft cannot be merged despite changes requested";

/// The text before the reason in the comment `override_review` posts.
pub(crate) const OVERRIDE_COMMENT_PREFIX: &str = "merged despite changes requested: ";

/// What `reopen` answers for an open merge request (Conflict).
pub(crate) const NOT_CLOSED: &str = "merge request is not closed";

/// What `reopen` answers for a merged merge request (Conflict).
pub(crate) const MERGED_IS_FINAL: &str = "a merged merge request cannot be reopened";

pub(crate) const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub(crate) fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn check_lore_id(field: &str, value: &str) -> Result<(), Error> {
    if is_hex(value, LORE_ID_LEN) {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{field} must be {LORE_ID_LEN} lowercase hex characters"
        )))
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

pub(crate) fn check_revision(value: &str) -> Result<(), Error> {
    if is_hex(value, REVISION_LEN) {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "revision must be {REVISION_LEN} lowercase hex characters"
        )))
    }
}

pub(crate) fn check_merge_revisions(revisions: &[String]) -> Result<(), Error> {
    if revisions.len() > MAX_MERGE_REVISIONS {
        return Err(Error::invalid(format!("at most {MAX_MERGE_REVISIONS} revisions")));
    }
    revisions.iter().try_for_each(|r| check_revision(r))
}

/// PostgreSQL text cannot hold a NUL, so one would come back Internal from the write.
pub(crate) fn refuse_nul(field: &str, value: &str) -> Result<(), Error> {
    if value.contains('\0') {
        Err(Error::invalid(format!("{field} must not contain a NUL byte")))
    } else {
        Ok(())
    }
}

/// Checks the `model` and `agent_type` of `comment` and `review`: each may be empty, at most
/// its cap, and holds no control character (Invalid).
pub(crate) fn check_provenance(model: &str, agent_type: &str) -> Result<(), Error> {
    for (field, value, max) in [
        ("model", model, MAX_MODEL_BYTES),
        ("agent_type", agent_type, MAX_AGENT_TYPE_BYTES),
    ] {
        if value.len() > max {
            return Err(Error::invalid(format!("{field} exceeds {max} bytes")));
        }
        if value.chars().any(char::is_control) {
            return Err(Error::invalid(format!("{field} must not contain a control character")));
        }
    }
    Ok(())
}

pub(crate) fn check_text(field: &str, value: &str, max: usize, required: bool) -> Result<(), Error> {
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
pub(crate) fn merge_request_id(id: &str) -> Result<String, Error> {
    if id.len() > MAX_ID_BYTES {
        return Err(Error::invalid(id_over_cap("merge request id")));
    }
    if !is_uuid_text(id) {
        return Err(Error::not_found(NO_MERGE_REQUEST));
    }
    Ok(id.to_ascii_lowercase())
}

fn check_comment_id_with(field: &str, id: &str, missing_msg: &str) -> Result<String, Error> {
    if id.len() > MAX_ID_BYTES {
        return Err(Error::invalid(id_over_cap(field)));
    }
    if !is_uuid_text(id) {
        return Err(Error::invalid(missing_msg));
    }
    Ok(id.to_ascii_lowercase())
}

/// Over [`MAX_ID_BYTES`] is Invalid with [`id_over_cap`]; any other id that is not uuid text is
/// [`NO_THREAD`].
pub(crate) fn comment_id(field: &str, id: &str) -> Result<String, Error> {
    check_comment_id_with(field, id, NO_THREAD)
}

pub(crate) fn revision_comment_id(field: &str, id: &str) -> Result<String, Error> {
    check_comment_id_with(field, id, NO_REVISION_THREAD)
}

/// Over [`MAX_ID_BYTES`] is Invalid; any other id that is not uuid text is [`NO_DRAFT`].
pub(crate) fn draft_id(id: &str) -> Result<String, Error> {
    if id.len() > MAX_ID_BYTES {
        return Err(Error::invalid(id_over_cap("draft_id")));
    }
    if !is_uuid_text(id) {
        return Err(Error::not_found(NO_DRAFT));
    }
    Ok(id.to_ascii_lowercase())
}

/// The canonical ids of the drafts a review sends. More than [`MAX_DRAFT_COMMENTS`], one over [`MAX_ID_BYTES`] or
/// one given twice is Invalid; any other id that is not uuid text is [`DRAFTS_MOVED`].
pub(crate) fn draft_ids(ids: &[String]) -> Result<Vec<String>, Error> {
    if ids.len() > MAX_DRAFT_COMMENTS {
        return Err(Error::invalid(format!("at most {MAX_DRAFT_COMMENTS} draft_ids")));
    }
    if ids.iter().any(|id| id.len() > MAX_ID_BYTES) {
        return Err(Error::invalid(id_over_cap("draft_ids")));
    }
    let ids: Vec<String> = ids.iter().map(|id| id.to_ascii_lowercase()).collect();
    let mut seen = HashSet::new();
    if !ids.iter().all(|id| seen.insert(id.as_str())) {
        return Err(Error::invalid(DRAFT_NAMED_TWICE));
    }
    if !ids.iter().all(|id| is_uuid_text(id)) {
        return Err(Error::conflict(DRAFTS_MOVED));
    }
    Ok(ids)
}

/// The input checks of a merge request comment, sent at once or saved as a draft; answers its canonical
/// thread root, `None` for a top-level comment.
pub(crate) fn check_comment(
    body: &str,
    file: &str,
    line: i64,
    side: &str,
    revision: &str,
    thread_root: &str,
) -> Result<Option<String>, Error> {
    check_comment_placement(body, file, line, side)?;
    if !revision.is_empty() {
        check_revision(revision)?;
    }
    if thread_root.is_empty() {
        return Ok(None);
    }
    comment_id("thread_root", thread_root).map(Some)
}

pub(crate) fn check_comment_placement(body: &str, file: &str, line: i64, side: &str) -> Result<(), Error> {
    check_text("body", body, MAX_BODY_BYTES, true)?;
    check_text("file", file, MAX_FILE_BYTES, false)?;
    if line < 0 {
        return Err(Error::invalid("line must not be negative"));
    }
    if line > 0 && file.is_empty() {
        return Err(Error::invalid("a line needs a file"));
    }
    if line > 0 && side != SIDE_OLD && side != SIDE_NEW {
        return Err(Error::invalid(format!(
            "a line needs side {SIDE_OLD:?} or {SIDE_NEW:?}"
        )));
    }
    if line == 0 && !side.is_empty() {
        return Err(Error::invalid("a side needs a line"));
    }
    Ok(())
}

fn resolve_limit_capped(limit: i64, max: i64) -> Result<i64, Error> {
    if limit < 0 {
        return Err(Error::invalid("limit must not be negative"));
    }
    if limit == 0 {
        return Ok(DEFAULT_PAGE_LIMIT.min(max));
    }
    Ok(limit.min(max))
}

/// `0` is the default and an over-ask is clamped; a negative limit is Invalid.
pub(crate) fn resolve_limit(limit: i64) -> Result<i64, Error> {
    resolve_limit_capped(limit, MAX_PAGE_LIMIT)
}

pub(crate) fn check_timeline_limit(limit: i64) -> Result<i64, Error> {
    resolve_limit_capped(limit, MAX_TIMELINE_LIMIT)
}

pub(crate) fn check_revision_comments_limit(limit: i64) -> Result<i64, Error> {
    resolve_limit_capped(limit, MAX_REVISION_COMMENTS_LIMIT)
}

pub(crate) fn check_activity_limit(limit: i64) -> Result<i64, Error> {
    resolve_limit_capped(limit, MAX_ACTIVITY_LIMIT)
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
pub(crate) fn page<T>(mut rows: Vec<(T, Position)>, limit: i64) -> (Vec<T>, String) {
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next = match rows.last() {
        Some((_, position)) if more => encode_cursor(position),
        _ => String::new(),
    };
    (rows.into_iter().map(|(item, _)| item).collect(), next)
}

pub(crate) fn check_create_bounds(
    title: &str,
    description: &str,
    draft: i64,
    labels: &[String],
    reviewers: &[String],
) -> Result<(), Error> {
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
pub(crate) fn check_title_description(title: &str, description: &str) -> Result<(), Error> {
    if title.is_empty() || title.len() > MAX_TITLE_BYTES {
        return Err(Error::invalid(format!("title must be 1 to {MAX_TITLE_BYTES} bytes")));
    }
    refuse_nul("title", title)?;
    check_text("description", description, MAX_DESCRIPTION_BYTES, false)
}

/// The list the author names in `create` and `set_reviewers`: at most [`MAX_REVIEWERS`]
/// handles, none longer than [`MAX_HANDLE_BYTES`] or holding a NUL. A reviewer who adds
/// themselves by `review` is not named, so it does not count against the cap.
pub(crate) fn check_reviewer_handles(reviewers: &[String]) -> Result<(), Error> {
    if reviewers.len() > MAX_REVIEWERS {
        return Err(Error::invalid(format!("at most {MAX_REVIEWERS} reviewers")));
    }
    if reviewers.iter().any(|h| h.len() > MAX_HANDLE_BYTES) {
        return Err(Error::invalid(format!(
            "a reviewer handle exceeds {MAX_HANDLE_BYTES} bytes"
        )));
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

/// An undeclared kind (lorehub has not declared `lorehub` with authz yet) is Unavailable like an
/// unreachable authz; every other error passes through.
pub(crate) fn authz_error(e: Error) -> Error {
    if e.status == Status::NotFound {
        Error::unavailable(format!("authz: {}", e.msg))
    } else {
        e
    }
}

pub(crate) fn directory_unavailable(e: Error) -> Error {
    Error::unavailable(format!("user directory unavailable: {}", e.msg))
}
