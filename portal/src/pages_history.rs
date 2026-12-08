//! The view models of the history, revision and branch pages and how each is built from what the
//! Lore client answered: finished strings, so the templates only lay them out. A revision's diff
//! is a line diff by `similar` of the two sides under the D7 text rule; a change that is not text shows
//! sizes only (D8). A link change is a link row, never read (D11 Q16).

use lore_wire::lore::model::v1::Branch;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, Revision};
use lore_wire::urc::model::Revision as ListedRevision;
use serde::Serialize;
use similar::{ChangeTag, TextDiff};

use crate::lore::content::Content;
use crate::lore::history::{Diff, Divergence, DIFF_CAP};
use crate::lore::linked::Link;
use crate::lore::{ListedRepository, LISTING_CAP};
use crate::pages::{ago, size, RepoView};
use crate::views::{initials, User};

/// The number a "cut at" note names for a diff.
const DIFF_CAP_LABEL: &str = "1,000";
const _: () = assert!(DIFF_CAP == 1000, "the diff cut note names 1,000");
const _: () = assert!(LISTING_CAP == 1000, "the branch cut note names 1,000");

/// How many changed files of one revision the portal reads and diffs; the rest are only listed.
pub(crate) const MAX_DIFFS: usize = 20;
/// How many branches get a head and an ahead/behind count; the rest are only named.
pub(crate) const MAX_BRANCH_DETAIL: usize = 50;
/// Lines of context around a change in a diff.
const CONTEXT: usize = 3;

/// `bytes` as lower-case hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes `text` is the hex of; none for an odd length, a non-hex digit or more than 128 digits.
pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || text.len() % 2 != 0 || text.len() > 128 || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// Days since 1970-01-01 as (year, month, day) in the proleptic Gregorian calendar.
fn civil(days: i64) -> (i64, u32, u32) {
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

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

const DAY_MS: u64 = 86_400_000;

/// "23 Nov 2026" for Unix milliseconds `ms`, in UTC.
fn date(ms: u64) -> String {
    let (year, month, day) = civil(i64::try_from(ms / DAY_MS).unwrap_or(0));
    format!("{day} {} {year}", MONTHS[month as usize - 1])
}

/// "13:58" for Unix milliseconds `ms`, in UTC.
fn clock(ms: u64) -> String {
    let minutes = ms / 60_000 % (24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The heading of the day `ms` falls on: "Today · 23 Nov 2026", "Yesterday · ...", or the date.
fn day_label(ms: u64, now_ms: u64) -> String {
    match (now_ms / DAY_MS).saturating_sub(ms / DAY_MS) {
        0 => format!("Today · {}", date(ms)),
        1 => format!("Yesterday · {}", date(ms)),
        _ => date(ms),
    }
}

fn short(bytes: &[u8]) -> String {
    hex(bytes).chars().take(7).collect()
}

// ---------------------------------------------------------------- history

#[derive(Serialize)]
struct HistoryRow {
    time: String,
    merge: bool,
    message: String,
    href: String,
    head: bool,
    initials: String,
    author: String,
    number: u64,
}

#[derive(Serialize)]
struct Day {
    label: String,
    rows: Vec<HistoryRow>,
}

#[derive(Serialize)]
pub(crate) struct HistoryPage {
    title: &'static str,
    tab: &'static str,
    user: User,
    repo: RepoView,
    /// Set when the page was asked for one path: the revision list has no path filter.
    path: Option<String>,
    days: Vec<Day>,
    count: usize,
    older: Option<String>,
    newest: Option<String>,
}

/// What the history page is built from.
pub(crate) struct HistoryInput<'a> {
    pub(crate) user: User,
    pub(crate) repo: RepoView,
    pub(crate) revisions: &'a [ListedRevision],
    /// Whether more revisions follow the last one.
    pub(crate) more: bool,
    /// The first page: its first revision is the branch's head.
    pub(crate) first: bool,
    pub(crate) path: Option<&'a str>,
    pub(crate) now_ms: u64,
}

/// The history page over one page of a branch's revisions, newest first, grouped by day.
pub(crate) fn history(input: HistoryInput<'_>) -> HistoryPage {
    let HistoryInput { user, repo, revisions, more, first, path, now_ms } = input;
    let mut days: Vec<Day> = Vec::new();
    for (index, revision) in revisions.iter().enumerate() {
        let label = day_label(revision.timestamp, now_ms);
        if days.last().is_none_or(|day| day.label != label) {
            days.push(Day { label, rows: Vec::new() });
        }
        let row = HistoryRow {
            time: clock(revision.timestamp),
            merge: revision.parent_other.is_some(),
            message: first_line(&revision.commit_message).to_string(),
            href: format!("{}/rev/{}", repo.href, hex(&revision.id)),
            head: first && index == 0,
            initials: initials(&revision.created_by),
            author: revision.created_by.clone(),
            number: revision.number,
        };
        if let Some(day) = days.last_mut() {
            day.rows.push(row);
        }
    }
    let older = more
        .then(|| revisions.last().and_then(|r| r.parent_self.as_ref()))
        .flatten()
        .map(|parent| format!("{}/history?older={}", repo.href, hex(parent)));
    HistoryPage {
        title: "History",
        tab: "history",
        path: path.map(str::to_string),
        count: revisions.len(),
        newest: (!first).then(|| format!("{}/history", repo.href)),
        days,
        older,
        user,
        repo,
    }
}

fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or_default()
}

// ---------------------------------------------------------------- revision

/// What the portal read of one side of a changed file.
pub(crate) enum Read {
    /// The change has no content on this side (an added file's "before").
    None,
    Content(Content),
    /// The read failed; the page says so and goes on.
    Failed,
}

/// `content` as text under the D7 rule: valid UTF-8 with no NUL.
fn as_text(content: &Content) -> Option<&str> {
    match content {
        Content::Bytes(bytes) => std::str::from_utf8(bytes).ok().filter(|t| !t.contains('\0')),
        _ => None,
    }
}

/// What a side reads as text: nothing is the empty text, a failed read is no text.
fn read_text(read: &Read) -> Option<&str> {
    match read {
        Read::None => Some(""),
        Read::Content(content) => as_text(content),
        Read::Failed => None,
    }
}

fn content_size(content: &Content) -> u64 {
    match content {
        Content::Bytes(bytes) => bytes.len() as u64,
        Content::TooLarge { size } | Content::CannotPreview { size } => *size,
    }
}

#[derive(Serialize)]
struct DiffRow {
    /// "ctx", "add" or "del".
    kind: &'static str,
    old: Option<usize>,
    new: Option<usize>,
    sign: &'static str,
    text: String,
}

#[derive(Serialize)]
struct Hunk {
    header: String,
    rows: Vec<DiffRow>,
}

/// One side of a file the diff does not show line by line.
#[derive(Serialize)]
struct SideView {
    size: Option<String>,
    hash: String,
}

#[derive(Serialize)]
struct FileDiff {
    status: &'static str,
    path: String,
    add: String,
    del: String,
    /// "text", "asset" or "unread".
    kind: &'static str,
    hunks: Vec<Hunk>,
    before: Option<SideView>,
    after: Option<SideView>,
    note: &'static str,
}

#[derive(Serialize)]
struct FileRow {
    status: &'static str,
    path: String,
    add: String,
    del: String,
}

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
pub(crate) struct RevisionPage {
    title: String,
    user: User,
    repo: RepoView,
    number: u64,
    headline: String,
    body: Option<String>,
    initials: String,
    author: String,
    committed: String,
    stamp: String,
    merge: bool,
    parents: Vec<ParentView>,
    /// The revision has no parent: there is nothing to diff against.
    no_parent: bool,
    count: usize,
    added: usize,
    removed: usize,
    files: Vec<FileRow>,
    links: Vec<LinkRow>,
    diffs: Vec<FileDiff>,
    /// Changed files listed without a diff.
    undiffed: usize,
    max_diffs: usize,
    cut: bool,
    cap: &'static str,
}

/// What the revision page is built from.
pub(crate) struct RevisionInput<'a> {
    pub(crate) user: User,
    pub(crate) repo: RepoView,
    pub(crate) revision: &'a Revision,
    /// The diff from the first parent; none when the revision has no parent.
    pub(crate) diff: Option<&'a Diff>,
    /// What was read of the first [`MAX_DIFFS`] of [`file_changes`], both sides each.
    pub(crate) reads: Vec<(Read, Read)>,
    pub(crate) known: &'a [ListedRepository],
    pub(crate) now_ms: u64,
}

/// The changes of a diff that are files: a folder or a link mount is not diffed line by line.
pub(crate) fn file_changes(diff: &Diff) -> Vec<&DiffChange> {
    diff.changes
        .iter()
        .filter(|c| c.node_type != NodeType::Directory as i32 && c.node_type != NodeType::Link as i32)
        .collect()
}

fn status(change: &DiffChange) -> &'static str {
    match change.action() {
        Action::Add => "A",
        Action::Delete => "D",
        Action::Move => "R",
        Action::Copy => "C",
        Action::Keep => "M",
    }
}

fn path_of(change: &DiffChange) -> String {
    if change.path_from.is_empty() || change.path_from == change.path {
        change.path.clone()
    } else {
        format!("{} → {}", change.path_from, change.path)
    }
}

fn side(read: &Read, change_hash: Option<&[u8]>) -> Option<SideView> {
    match read {
        Read::None => None,
        Read::Content(content) => {
            Some(SideView { size: Some(size(content_size(content))), hash: change_hash.map(hex).unwrap_or_default() })
        }
        Read::Failed => Some(SideView { size: None, hash: change_hash.map(hex).unwrap_or_default() }),
    }
}

/// The hunks of the line diff from `old` to `new`, and its added and removed line counts.
fn line_diff(old: &str, new: &str) -> (Vec<Hunk>, usize, usize) {
    let diff = TextDiff::from_lines(old, new);
    let (mut added, mut removed) = (0, 0);
    let mut hunks = Vec::new();
    for group in diff.grouped_ops(CONTEXT) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else { continue };
        let old_range = first.old_range().start..last.old_range().end;
        let new_range = first.new_range().start..last.new_range().end;
        let header = format!(
            "@@ -{},{} +{},{} @@",
            old_range.start + 1,
            old_range.len(),
            new_range.start + 1,
            new_range.len()
        );
        let mut rows = Vec::new();
        for op in &group {
            for change in diff.iter_changes(op) {
                let text = change.value().trim_end_matches(['\n', '\r']).to_string();
                let (kind, sign) = match change.tag() {
                    ChangeTag::Equal => ("ctx", ""),
                    ChangeTag::Insert => {
                        added += 1;
                        ("add", "+")
                    }
                    ChangeTag::Delete => {
                        removed += 1;
                        ("del", "-")
                    }
                };
                rows.push(DiffRow {
                    kind,
                    old: change.old_index().map(|i| i + 1),
                    new: change.new_index().map(|i| i + 1),
                    sign,
                    text,
                });
            }
        }
        hunks.push(Hunk { header, rows });
    }
    (hunks, added, removed)
}

/// The shown diff of one changed file from what was read of its two sides.
fn file_diff(change: &DiffChange, from: &Read, to: &Read) -> (FileDiff, usize, usize) {
    let hash = |a: &Option<lore_wire::lore::model::v1::Address>| a.as_ref().map(|a| a.hash.to_vec());
    let (from_hash, to_hash) = (hash(&change.content_from), hash(&change.content_to));
    let base = |kind, note| FileDiff {
        status: status(change),
        path: path_of(change),
        add: String::new(),
        del: String::new(),
        kind,
        hunks: Vec::new(),
        before: None,
        after: None,
        note,
    };
    if matches!(from, Read::Failed) || matches!(to, Read::Failed) {
        return (base("unread", "The content of this file could not be read."), 0, 0);
    }
    if let (Some(old), Some(new)) = (read_text(from), read_text(to)) {
        let (hunks, added, removed) = line_diff(old, new);
        let mut shown = base("text", "");
        shown.add = if added > 0 { format!("+{added}") } else { String::new() };
        shown.del = if removed > 0 { format!("−{removed}") } else { String::new() };
        shown.hunks = hunks;
        return (shown, added, removed);
    }
    let mut shown = base("asset", "Binary file, or larger than 1 MiB. The portal compares sizes, not contents.");
    shown.before = side(from, from_hash.as_deref());
    shown.after = side(to, to_hash.as_deref());
    let sized = |read: &Read| match read {
        Read::Content(content) => Some(size(content_size(content))),
        _ => None,
    };
    match change.action() {
        Action::Add => shown.add = sized(to).map(|s| format!("+{s}")).unwrap_or_default(),
        Action::Delete => shown.del = sized(from).map(|s| format!("−{s}")).unwrap_or_default(),
        _ => shown.add = sized(to).unwrap_or_default(),
    }
    (shown, 0, 0)
}

fn parent_view(repo: &RepoView, parent: &lore_wire::lore::thin_client::v1::revision::Parent) -> ParentView {
    ParentView {
        label: parent
            .identifier
            .as_ref()
            .map_or_else(|| format!("rev:{}", short(&parent.signature)), |i| format!("rev:{}", i.number)),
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
        target: link.repository.and_then(|r| known.iter().find(|k| k.id == r)).map(|k| k.name.clone()),
        unnamed: link.repository.is_none(),
    }
}

/// The revision page: its header, the changed files and a diff of each of the first [`MAX_DIFFS`].
pub(crate) fn revision(input: RevisionInput<'_>) -> RevisionPage {
    let RevisionInput { user, repo, revision, diff, reads, known, now_ms } = input;
    let changes = diff.map(file_changes).unwrap_or_default();
    let (mut diffs, mut added, mut removed) = (Vec::new(), 0, 0);
    let mut files = Vec::new();
    for (index, change) in changes.iter().enumerate() {
        match reads.get(index) {
            Some((from, to)) => {
                let (shown, a, d) = file_diff(change, from, to);
                added += a;
                removed += d;
                files.push(FileRow {
                    status: shown.status,
                    path: shown.path.clone(),
                    add: shown.add.clone(),
                    del: shown.del.clone(),
                });
                diffs.push(shown);
            }
            None => {
                let (path, add, del) = (path_of(change), String::new(), String::new());
                files.push(FileRow { status: status(change), path, add, del })
            }
        }
    }
    let links = diff
        .map(|d| d.links.iter().map(|l| link_row(&l.link, l.action, known)).collect())
        .unwrap_or_default();
    let message = revision.commit_message.trim();
    let body = message.split_once('\n').map(|(_, rest)| rest.trim()).filter(|rest| !rest.is_empty());
    let headline = first_line(message).to_string();
    let parents = revision.parent_self.iter().chain(&revision.parent_other).map(|p| parent_view(&repo, p)).collect();
    RevisionPage {
        title: format!("rev:{}", revision.number),
        number: revision.number,
        body: body.map(str::to_string),
        initials: initials(&revision.created_by),
        author: revision.created_by.clone(),
        committed: ago(revision.timestamp, now_ms),
        stamp: format!("{} {} UTC", date(revision.timestamp), clock(revision.timestamp)),
        merge: revision.parent_other.is_some(),
        parents,
        no_parent: revision.parent_self.is_none(),
        count: files.len(),
        undiffed: files.len().saturating_sub(diffs.len()),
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

// ---------------------------------------------------------------- branches

/// What one branch row is built from: the branch, its head revision and its movement from the
/// default branch, when they were read.
pub(crate) struct BranchInput<'a> {
    pub(crate) branch: &'a Branch,
    pub(crate) head: Option<&'a ListedRevision>,
    pub(crate) divergence: Option<Divergence>,
}

#[derive(Serialize)]
struct Head {
    number: u64,
    href: String,
    message: String,
    initials: String,
    author: String,
    when: String,
}

#[derive(Serialize)]
struct Ab {
    behind: String,
    ahead: String,
    behind_width: u32,
    ahead_width: u32,
}

#[derive(Serialize)]
struct BranchRow {
    name: String,
    default: bool,
    head: Option<Head>,
    ab: Option<Ab>,
}

#[derive(Serialize)]
pub(crate) struct BranchesPage {
    title: &'static str,
    tab: &'static str,
    user: User,
    repo: RepoView,
    default_name: String,
    rows: Vec<BranchRow>,
    count: usize,
    cut: bool,
    cap: &'static str,
    detail: usize,
    detail_cut: bool,
}

/// The bar width in pixels of a count: none for 0, growing with the count's magnitude up to 60.
fn bar(count: usize) -> u32 {
    if count == 0 { 0 } else { (3 + 8 * count.ilog2()).min(60) }
}

/// The branches page; ahead/behind are "since fork" (D11 Q15) and absent for a branch not forked
/// from the default branch.
pub(crate) fn branches(
    user: User,
    repo: RepoView,
    default: &Branch,
    inputs: &[BranchInput<'_>],
    cut: bool,
    now_ms: u64,
) -> BranchesPage {
    let rows = inputs
        .iter()
        .map(|input| BranchRow {
            name: input.branch.name.clone(),
            default: input.branch.id == default.id,
            head: input.head.map(|r| Head {
                number: r.number,
                href: format!("{}/rev/{}", repo.href, hex(&r.id)),
                message: first_line(&r.commit_message).to_string(),
                initials: initials(&r.created_by),
                author: r.created_by.clone(),
                when: ago(r.timestamp, now_ms),
            }),
            ab: input.divergence.map(|d| Ab {
                behind: d.behind.label(),
                ahead: d.ahead.label(),
                behind_width: bar(d.behind.revisions),
                ahead_width: bar(d.ahead.revisions),
            }),
        })
        .collect::<Vec<_>>();
    BranchesPage {
        title: "Branches",
        tab: "branches",
        default_name: default.name.clone(),
        count: rows.len(),
        detail: MAX_BRANCH_DETAIL,
        detail_cut: rows.len() > MAX_BRANCH_DETAIL,
        cap: "1,000",
        rows,
        cut,
        user,
        repo,
    }
}

#[cfg(test)]
#[path = "pages_history_tests.rs"]
mod tests;
