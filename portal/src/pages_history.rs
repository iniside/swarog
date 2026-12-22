//! The view models of the history, revision and branch pages and how each is built from what the
//! Lore client answered: finished strings, so the templates only lay them out. A revision's diff
//! is a line diff by `similar` of the two sides under the D7 text rule; a change that is not text shows
//! sizes only (D8). A link change is a link row, never read (D11 Q16).

use lore_wire::lore::thin_client::v1::{Action, Revision};
use lore_wire::urc::model::Revision as ListedRevision;
use std::collections::HashMap;
use std::time::Instant;

use serde::Serialize;

use crate::checks;
use crate::cursor_trail::trail_text;
use crate::gateway::review::MergeRevisionRef;
use crate::lore::history::{Diff, DIFF_CAP};
use crate::lore::linked::Link;
use crate::lore::{ListedRepository, LISTING_CAP};
use crate::manage_pages::Banner;
use crate::merge_request_pages::Thread;
use crate::pages::RepoView;
use crate::pages_diff::{diffs, file_changes, Diffs, FileDiff, FileRow, Read, MAX_DIFFS};
use crate::review_pages::segment;
use crate::views::{initials, Names, User};

pub(crate) use crate::pages_branches::{
    branches, stale, BranchCounts, BranchInput, BranchesInput, OpenSources, ResultPanel, ResultRow, Show, SourceOf,
    DELETE_MERGED_DIALOG,
};
#[cfg(test)]
pub(crate) use crate::pages_branches::{BranchesPage, STALE_AFTER_MS};

/// The number a "cut at" note names for a diff.
pub(crate) const DIFF_CAP_LABEL: &str = "1,000";
const _: () = assert!(DIFF_CAP == 1000, "the diff cut note names 1,000");
const _: () = assert!(LISTING_CAP == 1000, "the branch cut note names 1,000");

/// How many branches one branches page lists; each gets a head and an ahead/behind count.
pub(crate) const BRANCH_PAGE: usize = 50;
/// `bytes` as lower-case hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes `text` is the hex of; none for an odd length, a non-hex digit or more than 128 digits.
pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) || text.len() > 128 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// Days since 1970-01-01 as (year, month, day) in the proleptic Gregorian calendar.
pub(crate) fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// Days since 1970-01-01 of the civil date (Howard Hinnant's algorithm); the inverse of [`civil`].
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let shifted = (i64::from(month) + 9) % 12;
    let doy = (153 * shifted + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub(crate) const DAY_MS: u64 = 86_400_000;

/// "23 Nov 2026" for Unix milliseconds `ms`, in UTC.
pub(crate) fn date(ms: u64) -> String {
    let (year, month, day) = civil(i64::try_from(ms / DAY_MS).unwrap_or(0));
    format!("{day} {} {year}", MONTHS[month as usize - 1])
}

/// "13:58" for Unix milliseconds `ms`, in UTC.
pub(crate) fn clock(ms: u64) -> String {
    let minutes = ms / 60_000 % (24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// How many UTC days before `now_ms` the day `ms` falls on is.
fn days_before(ms: u64, now_ms: u64) -> u64 {
    (now_ms / DAY_MS).saturating_sub(ms / DAY_MS)
}

/// The heading of the day `ms` falls on: "Today · 23 Nov 2026", "Yesterday · ...", or the date.
pub(crate) fn day_label(ms: u64, now_ms: u64) -> String {
    match days_before(ms, now_ms) {
        0 => format!("Today · {}", date(ms)),
        1 => format!("Yesterday · {}", date(ms)),
        _ => date(ms),
    }
}

/// The rows of one day, newest first, under its [`day_label`].
#[derive(Serialize)]
pub(crate) struct Day<R> {
    /// "Today · 23 Nov 2026"; empty for rows with no time.
    pub(crate) label: String,
    pub(crate) rows: Vec<R>,
}

/// `rows`, each with the label of its day, in order, folded into days: a row joins the day before it when the
/// labels match, else starts a new one.
pub(crate) fn days<R>(rows: impl IntoIterator<Item = (String, R)>) -> Vec<Day<R>> {
    let mut days: Vec<Day<R>> = Vec::new();
    for (label, row) in rows {
        match days.last_mut() {
            Some(day) if day.label == label => day.rows.push(row),
            _ => days.push(Day { label, rows: vec![row] }),
        }
    }
    days
}

/// When `ms` was, for "committed ...": "today at 13:58", "yesterday at 16:04" or "on 21 Nov 2026 at 17:30".
fn day_and_time(ms: u64, now_ms: u64) -> String {
    let day = match days_before(ms, now_ms) {
        0 => "today".to_string(),
        1 => "yesterday".to_string(),
        _ => format!("on {}", date(ms)),
    };
    format!("{day} at {}", clock(ms))
}

fn short(bytes: &[u8]) -> String {
    hex(bytes).chars().take(7).collect()
}

// ---------------------------------------------------------------- history

#[derive(Serialize)]
struct MergedIn {
    href: String,
    number: i64,
}

#[derive(Serialize)]
struct HistoryRow {
    time: String,
    merge: bool,
    merge_request: Option<MergedIn>,
    message: String,
    href: String,
    head: bool,
    initials: String,
    author: String,
    number: u64,
    /// The full revision id, for Copy.
    id: String,
    /// The Files tab pinned to this revision, on the page's branch.
    browse: String,
}

#[derive(Serialize)]
pub(crate) struct HistoryPage {
    title: &'static str,
    tab: &'static str,
    user: Option<User>,
    repo: RepoView,
    /// Set when the page was asked for one path: the revision list has no path filter.
    path: Option<String>,
    days: Vec<Day<HistoryRow>>,
    count: usize,
    older: Option<String>,
    /// The page before this one: none on the first page.
    newer: Option<String>,
}

/// What the history page is built from.
pub(crate) struct HistoryInput<'a> {
    pub(crate) user: Option<User>,
    pub(crate) repo: RepoView,
    pub(crate) revisions: &'a [ListedRevision],
    /// Whether more revisions follow the last one.
    pub(crate) more: bool,
    /// The signature (hex) the page continues from; none on the first page, whose first revision is the branch's head.
    pub(crate) from: Option<&'a str>,
    /// The signatures (hex) the pages between the first and this one continued from, oldest first
    /// ([`crate::cursor_trail`]); empty on the first two pages.
    pub(crate) trail: &'a [String],
    pub(crate) path: Option<&'a str>,
    /// The account names of the revisions' authors.
    pub(crate) names: &'a Names,
    pub(crate) merges: &'a HashMap<String, MergeRevisionRef>,
    pub(crate) now_ms: u64,
}

/// The history page over one page of a branch's revisions, newest first, grouped by day.
pub(crate) fn history(input: HistoryInput<'_>) -> HistoryPage {
    let HistoryInput {
        user,
        repo,
        revisions,
        more,
        from,
        trail,
        path,
        names,
        merges,
        now_ms,
    } = input;
    let first = from.is_none();
    let days = days(revisions.iter().enumerate().map(|(index, revision)| {
        let id = hex(&revision.id);
        let merge = revision.parent_other.is_some();
        let merge_request = if merge {
            merges.get(&id).map(|m| MergedIn {
                href: format!("{}/mr/{}", repo.href, segment(&m.merge_request_id)),
                number: m.number,
            })
        } else {
            None
        };
        let row = HistoryRow {
            time: clock(revision.timestamp),
            merge,
            merge_request,
            message: first_line(&revision.commit_message).to_string(),
            href: format!("{}/rev/{id}", repo.href),
            head: first && index == 0,
            initials: initials(&names.of(&revision.created_by)),
            author: names.of(&revision.created_by),
            number: revision.number,
            id,
            browse: browse_at(&repo, &revision.id),
        };
        (day_label(revision.timestamp, now_ms), row)
    }));
    let older = more
        .then(|| revisions.last().and_then(|r| r.parent_self.as_ref()))
        .flatten()
        .map(|parent| {
            let mut after = trail.to_vec();
            after.extend(from.map(str::to_string));
            history_href(&repo, &hex(parent), &after)
        });
    // Newer goes back one page: to the trail's last page, or the first page when the trail is empty.
    let newer = from.map(|_| match trail.split_last() {
        Some((last, before)) => history_href(&repo, last, before),
        None => repo.link("/history"),
    });
    HistoryPage {
        title: "History",
        tab: "history",
        path: path.map(str::to_string),
        count: revisions.len(),
        newer,
        days,
        older,
        user,
        repo,
    }
}

/// The history page of `repo` continuing from `older` (hex) after the pages of `trail`.
fn history_href(repo: &RepoView, older: &str, trail: &[String]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("older", older);
    if !trail.is_empty() {
        query.append_pair("trail", &trail_text(trail));
    }
    repo.link_with_query(&format!("/history?{}", query.finish()))
}

pub(crate) fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or_default()
}

// ---------------------------------------------------------------- revision

#[derive(Serialize)]
struct LinkRow {
    name: String,
    action: &'static str,
    href: Option<String>,
    /// The repository's name when the user's list has it.
    target: Option<String>,
    unnamed: bool,
}

#[derive(Serialize)]
struct ParentView {
    label: String,
    href: String,
}

#[derive(Serialize)]
struct RevisionMergeRequest {
    href: String,
    number: i64,
    target: String,
}

pub(crate) struct MergedRequest {
    pub(crate) id: String,
    pub(crate) number: i64,
    pub(crate) target: String,
}

#[derive(Serialize)]
pub(crate) struct RevisionPage {
    title: String,
    user: Option<User>,
    pub(crate) repo: RepoView,
    pub(crate) href: String,
    pub(crate) revision: String,
    number: u64,
    /// The full revision id, for Copy id.
    id: String,
    /// The Files tab pinned to this revision.
    browse: String,
    headline: String,
    body: Option<String>,
    initials: String,
    author: String,
    committed: String,
    merge: bool,
    merge_request: Option<RevisionMergeRequest>,
    parents: Vec<ParentView>,
    /// The revision has no parent: there is nothing to diff against.
    no_parent: bool,
    pub(crate) banner: Option<Banner>,
    /// The build statuses of the revision; set by the handler, none from a gateway without checks.
    pub(crate) checks: Option<checks::Panel>,
    pub(crate) more_comments: bool,
    pub(crate) elsewhere: Vec<Thread>,
    pub(crate) general_threads: Vec<Thread>,
    pub(crate) comment: String,
    count: usize,
    added: usize,
    removed: usize,
    files: Vec<FileRow>,
    links: Vec<LinkRow>,
    pub(crate) diffs: Vec<FileDiff>,
    /// The image files among them, each a row that links the file.
    pub(crate) linked: Vec<FileDiff>,
    /// Changed files listed without a diff.
    undiffed: usize,
    /// The reads stopped at the page's deadline: the files past them are listed without a diff.
    late: bool,
    max_diffs: usize,
    cut: bool,
    cap: &'static str,
}

/// What the revision page is built from.
pub(crate) struct RevisionInput<'a> {
    pub(crate) user: Option<User>,
    pub(crate) repo: RepoView,
    pub(crate) revision: &'a Revision,
    /// The diff from the first parent; none when the revision has no parent.
    pub(crate) diff: Option<&'a Diff>,
    /// What was read of the first [`MAX_DIFFS`] of [`file_changes`], both sides each, in order.
    pub(crate) reads: Vec<(Read, Read)>,
    /// The reads stopped at the page's deadline, before all of the first [`MAX_DIFFS`] were read.
    pub(crate) late: bool,
    /// When the line diffs give up: a file not diffed by then says its diff took too long.
    pub(crate) deadline: Instant,
    pub(crate) known: &'a [ListedRepository],
    /// The account name of the revision's author.
    pub(crate) names: &'a Names,
    pub(crate) merge_request: Option<MergedRequest>,
    pub(crate) now_ms: u64,
}

fn parent_view(repo: &RepoView, parent: &lore_wire::lore::thin_client::v1::revision::Parent) -> ParentView {
    ParentView {
        label: parent.identifier.as_ref().map_or_else(
            || format!("rev:{}", short(&parent.signature)),
            |i| format!("rev:{}", i.number),
        ),
        href: format!("{}/rev/{}", repo.href, hex(&parent.signature)),
    }
}

fn link_row(link: &Link, action: Action, known: &[ListedRepository]) -> LinkRow {
    LinkRow {
        name: link.path.rsplit('/').next().unwrap_or(&link.path).to_string(),
        action: match action {
            Action::Add => "added",
            Action::Delete => "removed",
            Action::Move => "moved",
            Action::Copy => "copied",
            Action::Keep => "re-pinned",
        },
        href: link.repository.map(|r| format!("/r/{}", r.hex())),
        target: link
            .repository
            .and_then(|r| known.iter().find(|k| k.id == r))
            .map(|k| k.name.clone()),
        unnamed: link.repository.is_none(),
    }
}

/// The Files tab of `repo` pinned to the revision `signature` (`?rev=`), naming the page's branch for the links back.
fn browse_at(repo: &RepoView, signature: &[u8]) -> String {
    format!("{}{}", repo.href, repo.pinned_query(signature))
}

/// The revision page: its header, the changed files and a diff of each of the first [`MAX_DIFFS`].
pub(crate) fn revision(input: RevisionInput<'_>) -> RevisionPage {
    let RevisionInput {
        user,
        repo,
        revision,
        diff,
        reads,
        late,
        deadline,
        known,
        names,
        merge_request,
        now_ms,
    } = input;
    let changes = diff.map(file_changes).unwrap_or_default();
    let Diffs {
        diffs,
        files,
        added,
        removed,
        ..
    } = diffs(&changes, &reads, deadline);
    let links = diff
        .map(|d| d.links.iter().map(|l| link_row(&l.link, l.action, known)).collect())
        .unwrap_or_default();
    let message = revision.commit_message.trim();
    let body = message
        .split_once('\n')
        .map(|(_, rest)| rest.trim())
        .filter(|rest| !rest.is_empty());
    let headline = first_line(message).to_string();
    let merge = revision.parent_other.is_some();
    let merge_request = if merge {
        merge_request.map(|m| RevisionMergeRequest {
            href: format!("{}/mr/{}", repo.href, segment(&m.id)),
            number: m.number,
            target: m.target,
        })
    } else {
        None
    };
    let parents = revision
        .parent_self
        .iter()
        .chain(&revision.parent_other)
        .map(|p| parent_view(&repo, p))
        .collect();
    let id = hex(&revision.signature);
    let href = format!("{}/rev/{id}", repo.href);
    RevisionPage {
        title: format!("rev:{}", revision.number),
        number: revision.number,
        body: body.map(str::to_string),
        initials: initials(&names.of(&revision.created_by)),
        author: names.of(&revision.created_by),
        href,
        revision: id.clone(),
        id,
        browse: browse_at(&repo, &revision.signature),
        committed: day_and_time(revision.timestamp, now_ms),
        merge,
        merge_request,
        parents,
        no_parent: revision.parent_self.is_none(),
        banner: None,
        checks: None,
        more_comments: false,
        elsewhere: Vec::new(),
        general_threads: Vec::new(),
        comment: String::new(),
        count: files.len(),
        linked: Vec::new(),
        undiffed: files.len().saturating_sub(diffs.len()),
        late,
        max_diffs: MAX_DIFFS,
        cut: diff.is_some_and(|d| d.cut),
        cap: DIFF_CAP_LABEL,
        headline,
        added,
        removed,
        files,
        links,
        diffs,
        user,
        repo,
    }
}

// What the tests of this module and of the diff it draws share.
#[cfg(test)]
use crate::{
    lore::content::Content,
    pages::size,
    pages_diff::{binary, binary_view, Binary, MAX_FILE_ROWS, MAX_PAGE_ROWS},
};

#[cfg(test)]
#[path = "pages_history_tests.rs"]
pub(crate) mod tests;
