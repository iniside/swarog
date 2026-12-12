//! The view models of the history, revision and branch pages and how each is built from what the
//! Lore client answered: finished strings, so the templates only lay them out. A revision's diff
//! is a line diff by `similar` of the two sides under the D7 text rule; a change that is not text shows
//! sizes only (D8). A link change is a link row, never read (D11 Q16).

use lore_wire::lore::model::v1::Branch;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, Revision};
use lore_wire::urc::model::Revision as ListedRevision;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;
use similar::{ChangeTag, DiffTag, TextDiff};

use crate::cursor_trail::trail_text;
use crate::lore::content::Content;
use crate::lore::history::{Diff, Divergence, DIFF_CAP};
use crate::lore::linked::Link;
use crate::lore::{ListedRepository, LISTING_CAP};
use crate::merge_request_pages::{query_value, Thread};
use crate::review_pages::segment;
use crate::pages::{ago, size, RepoView};
use crate::views::{initials, Names, User};

/// The number a "cut at" note names for a diff.
pub(crate) const DIFF_CAP_LABEL: &str = "1,000";
const _: () = assert!(DIFF_CAP == 1000, "the diff cut note names 1,000");
const _: () = assert!(LISTING_CAP == 1000, "the branch cut note names 1,000");

/// How many changed files of one revision the portal reads and diffs; the rest are only listed.
pub(crate) const MAX_DIFFS: usize = 20;
/// How many branches one branches page lists; each gets a head and an ahead/behind count.
pub(crate) const BRANCH_PAGE: usize = 50;
/// Lines of context around a change in a diff.
const CONTEXT: usize = 3;
/// The most diff rows one changed file shows; a file with more says its diff is too large.
pub(crate) const MAX_FILE_ROWS: usize = 2_000;
/// The most diff rows one revision page shows, its files together; past it a diff is too large.
pub(crate) const MAX_PAGE_ROWS: usize = 10_000;
/// How long the line diffs of one revision page may take together; a diff past it says it took too long.
pub(crate) const DIFF_TIME: Duration = Duration::from_secs(2);

/// `bytes` as lower-case hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes `text` is the hex of; none for an odd length, a non-hex digit or more than 128 digits.
pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) || text.len() > 128 || !text.is_ascii() {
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
struct HistoryRow {
    time: String,
    merge: bool,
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
struct Day {
    label: String,
    rows: Vec<HistoryRow>,
}

#[derive(Serialize)]
pub(crate) struct HistoryPage {
    title: &'static str,
    tab: &'static str,
    user: Option<User>,
    repo: RepoView,
    /// Set when the page was asked for one path: the revision list has no path filter.
    path: Option<String>,
    days: Vec<Day>,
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
    pub(crate) now_ms: u64,
}

/// The history page over one page of a branch's revisions, newest first, grouped by day.
pub(crate) fn history(input: HistoryInput<'_>) -> HistoryPage {
    let HistoryInput { user, repo, revisions, more, from, trail, path, names, now_ms } = input;
    let first = from.is_none();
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
            initials: initials(&names.of(&revision.created_by)),
            author: names.of(&revision.created_by),
            number: revision.number,
            id: hex(&revision.id),
            browse: browse_at(&repo, &revision.id),
        };
        if let Some(day) = days.last_mut() {
            day.rows.push(row);
        }
    }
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
pub(crate) struct DiffRow {
    /// "ctx", "add" or "del".
    kind: &'static str,
    pub(crate) old: Option<usize>,
    pub(crate) new: Option<usize>,
    sign: &'static str,
    text: String,
    /// The review threads on this line: only the merge request Files changed page fills it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) threads: Vec<Thread>,
}

#[derive(Serialize)]
pub(crate) struct Hunk {
    header: String,
    pub(crate) rows: Vec<DiffRow>,
}

/// One side of a file the diff does not show line by line.
#[derive(Serialize)]
struct SideView {
    size: Option<String>,
    hash: String,
}

#[derive(Serialize)]
pub(crate) struct FileDiff {
    status: &'static str,
    path: String,
    add: String,
    del: String,
    /// "text", "asset", "unread", "large" (past a row cap) or "slow" (past the diff deadline).
    kind: &'static str,
    pub(crate) hunks: Vec<Hunk>,
    before: Option<SideView>,
    after: Option<SideView>,
    note: String,
}

#[derive(Serialize)]
pub(crate) struct FileRow {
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
    user: Option<User>,
    repo: RepoView,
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

/// What the line diff of one file came to.
enum LineDiff {
    Shown { hunks: Vec<Hunk>, added: usize, removed: usize, rows: usize },
    /// The diff has more rows than the file may show.
    TooLarge,
    /// The deadline passed before the diff was done.
    TooSlow,
}

/// The rows a group of diff operations shows: its kept lines once, its replaced lines on both sides.
fn rows_of(group: &[similar::DiffOp]) -> usize {
    group
        .iter()
        .map(|op| match op.tag() {
            DiffTag::Equal => op.old_range().len(),
            _ => op.old_range().len() + op.new_range().len(),
        })
        .sum()
}

/// The hunks of the line diff from `old` to `new` with its added, removed and shown row counts;
/// too slow when `deadline` passes, too large when it has more than `max_rows` rows.
fn line_diff(old: &str, new: &str, deadline: Instant, max_rows: usize) -> LineDiff {
    if Instant::now() >= deadline {
        return LineDiff::TooSlow;
    }
    // At the deadline `similar` stops looking for the shortest diff and answers a coarse one, which
    // the check after it turns down.
    let diff = TextDiff::configure().deadline(deadline).diff_lines(old, new);
    if Instant::now() >= deadline {
        return LineDiff::TooSlow;
    }
    let groups = diff.grouped_ops(CONTEXT);
    let rows = groups.iter().map(|group| rows_of(group)).sum::<usize>();
    if rows > max_rows {
        return LineDiff::TooLarge;
    }
    let (mut added, mut removed) = (0, 0);
    let mut hunks = Vec::new();
    for group in groups {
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
                    threads: Vec::new(),
                });
            }
        }
        hunks.push(Hunk { header, rows });
    }
    LineDiff::Shown { hunks, added, removed, rows }
}

/// The line ending `text` uses, "CRLF" when any line ends in CR LF, else "LF"; none for text without a line break.
fn line_ending(text: &str) -> Option<&'static str> {
    if text.contains("\r\n") {
        Some("CRLF")
    } else if text.contains('\n') {
        Some("LF")
    } else {
        None
    }
}

/// What one shown file diff came to: the diff, its added and removed lines, the rows it shows and what it adds to the
/// binary totals.
struct Shown {
    diff: FileDiff,
    added: usize,
    removed: usize,
    rows: usize,
    sized: AssetSize,
}

/// What one shown file diff adds to the binary totals: nothing for a file compared line by line, the bytes an asset
/// grew or shrank by, or unknown when a side's size was not read.
#[derive(Clone, Copy)]
enum AssetSize {
    Text,
    Asset { grew: u64, shrank: u64 },
    Unknown,
}

/// The bytes the asset files of a diff grew and shrank by in total, and how many asset files there are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Binary {
    pub(crate) files: usize,
    pub(crate) added: u64,
    pub(crate) removed: u64,
}

/// The shown diff of one changed file from what was read of its two sides; a line diff shows at
/// most `max_rows` rows and gives up at `deadline`.
fn file_diff(change: &DiffChange, from: &Read, to: &Read, deadline: Instant, max_rows: usize) -> Shown {
    let hash = |a: &Option<lore_wire::lore::model::v1::Address>| a.as_ref().map(|a| a.hash.to_vec());
    let (from_hash, to_hash) = (hash(&change.content_from), hash(&change.content_to));
    let base = |kind, note: String| FileDiff {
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
    let only = |diff| Shown { diff, added: 0, removed: 0, rows: 0, sized: AssetSize::Text };
    if matches!(from, Read::Failed) || matches!(to, Read::Failed) {
        let diff = base("unread", "The content of this file could not be read.".to_string());
        return Shown { sized: AssetSize::Unknown, ..only(diff) };
    }
    if let (Some(old), Some(new)) = (read_text(from), read_text(to)) {
        // Lines are compared without their CR, so a file whose line endings changed shows only its real edits, and
        // a note says the endings changed.
        let endings = match (line_ending(old), line_ending(new)) {
            (Some(before), Some(after)) if before != after => format!("Line endings changed from {before} to {after}."),
            _ => String::new(),
        };
        let (old, new) = (old.replace("\r\n", "\n"), new.replace("\r\n", "\n"));
        return match line_diff(&old, &new, deadline, max_rows) {
            LineDiff::Shown { hunks, added, removed, rows } => {
                let mut shown = base("text", endings);
                shown.add = if added > 0 { format!("+{added}") } else { String::new() };
                shown.del = if removed > 0 { format!("−{removed}") } else { String::new() };
                shown.hunks = hunks;
                Shown { diff: shown, added, removed, rows, sized: AssetSize::Text }
            }
            given_up @ (LineDiff::TooLarge | LineDiff::TooSlow) => {
                let (before, after) = (old.lines().count(), new.lines().count());
                let (kind, why) = match given_up {
                    LineDiff::TooSlow => ("slow", "took too long to compute"),
                    _ => ("large", "is too large to show"),
                };
                only(base(kind, format!("This diff {why}. Lines before: {before}, after: {after}.")))
            }
        };
    }
    let note = "Binary file, or larger than 1 MiB. The portal compares sizes, not contents.".to_string();
    let mut shown = base("asset", note);
    shown.before = side(from, from_hash.as_deref());
    shown.after = side(to, to_hash.as_deref());
    let sized = asset_size(change, from, to);
    match (change.action(), sized) {
        (Action::Add, AssetSize::Asset { grew, .. }) => shown.add = format!("+{}", size(grew)),
        (Action::Delete, AssetSize::Asset { shrank, .. }) => shown.del = format!("−{}", size(shrank)),
        (_, AssetSize::Asset { grew, shrank: 0 }) => shown.add = format!("+{}", size(grew)),
        (_, AssetSize::Asset { shrank, .. }) => shown.del = format!("−{}", size(shrank)),
        _ => {}
    }
    Shown { sized, ..only(shown) }
}

/// What the changed file `change` adds to the binary totals from what was read of its two sides `from` and `to`: a
/// file both of whose sides read as text is compared line by line, any other is an asset whose sizes are compared.
fn asset_size(change: &DiffChange, from: &Read, to: &Read) -> AssetSize {
    if matches!(from, Read::Failed) || matches!(to, Read::Failed) {
        return AssetSize::Unknown;
    }
    if read_text(from).is_some() && read_text(to).is_some() {
        return AssetSize::Text;
    }
    let sized = |read: &Read| match read {
        Read::Content(content) => Some(content_size(content)),
        _ => None,
    };
    match (change.action(), sized(from), sized(to)) {
        (Action::Add, _, Some(after)) => AssetSize::Asset { grew: after, shrank: 0 },
        (Action::Delete, Some(before), _) => AssetSize::Asset { grew: 0, shrank: before },
        (Action::Add | Action::Delete, _, _) => AssetSize::Unknown,
        // A modified file shows how much it grew or shrank.
        (_, Some(before), Some(after)) => {
            AssetSize::Asset { grew: after.saturating_sub(before), shrank: before.saturating_sub(after) }
        }
        _ => AssetSize::Unknown,
    }
}

/// `total` with one more file's `sized` added; none once a size is unknown.
fn add_size(total: Option<Binary>, sized: AssetSize) -> Option<Binary> {
    match (total, sized) {
        (Some(total), AssetSize::Text) => Some(total),
        (Some(total), AssetSize::Asset { grew, shrank }) => {
            Some(Binary { files: total.files + 1, added: total.added + grew, removed: total.removed + shrank })
        }
        _ => None,
    }
}

/// The binary totals of `changes` from what `reads` (in order) holds of their sides, the sizes alone with no line diff:
/// none when a change was not read or an asset's size is unknown, the same totals [`diffs`] gives.
pub(crate) fn binary(changes: &[&DiffChange], reads: &[(Read, Read)]) -> Option<Binary> {
    changes.iter().enumerate().try_fold(Binary::default(), |total, (index, change)| {
        let (from, to) = reads.get(index)?;
        add_size(Some(total), asset_size(change, from, to))
    })
}

/// A page's binary totals as it shows them: the bytes the asset files grew and shrank by, sized for reading.
#[derive(Serialize)]
pub(crate) struct BinaryView {
    pub(crate) added: String,
    pub(crate) removed: String,
}

/// The [`BinaryView`] of `binary`; none with no total or no asset file.
pub(crate) fn binary_view(binary: Option<Binary>) -> Option<BinaryView> {
    binary.filter(|binary| binary.files > 0).map(|Binary { added, removed, .. }| BinaryView { added: size(added), removed: size(removed) })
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

/// What the diffs of a page come to: a diff of each change that was read, a row for every change and the lines added and
/// removed in total.
pub(crate) struct Diffs {
    pub(crate) diffs: Vec<FileDiff>,
    pub(crate) files: Vec<FileRow>,
    pub(crate) added: usize,
    pub(crate) removed: usize,
    /// The binary totals of the asset files; none when a change was not read or an asset's size is unknown, so a page
    /// leaves them out, never shows a wrong number.
    pub(crate) binary: Option<Binary>,
}

/// A diff of each of `changes` that has its two sides in `reads` (in order) and a row for each, the line diffs under
/// [`MAX_FILE_ROWS`] each and [`MAX_PAGE_ROWS`] together and given up at `deadline`.
pub(crate) fn diffs(changes: &[&DiffChange], reads: &[(Read, Read)], deadline: Instant) -> Diffs {
    let (mut diffs, mut added, mut removed, mut rows) = (Vec::new(), 0, 0, 0);
    let mut binary = Some(Binary::default());
    let mut files = Vec::new();
    for (index, change) in changes.iter().enumerate() {
        match reads.get(index) {
            Some((from, to)) => {
                let max_rows = MAX_FILE_ROWS.min(MAX_PAGE_ROWS - rows);
                let Shown { diff: shown, added: a, removed: d, rows: r, sized } =
                    file_diff(change, from, to, deadline, max_rows);
                added += a;
                removed += d;
                rows += r;
                binary = add_size(binary, sized);
                files.push(FileRow {
                    status: shown.status,
                    path: shown.path.clone(),
                    add: shown.add.clone(),
                    del: shown.del.clone(),
                });
                diffs.push(shown);
            }
            None => {
                binary = None;
                let (path, add, del) = (path_of(change), String::new(), String::new());
                files.push(FileRow { status: status(change), path, add, del })
            }
        }
    }
    Diffs { diffs, files, added, removed, binary }
}

/// The Files tab of `repo` pinned to the revision `signature` (`?rev=`), naming the page's branch for the links back.
fn browse_at(repo: &RepoView, signature: &[u8]) -> String {
    format!("{}?rev={}{}", repo.href, hex(signature), repo.on.replacen('?', "&", 1))
}

/// The revision page: its header, the changed files and a diff of each of the first [`MAX_DIFFS`].
pub(crate) fn revision(input: RevisionInput<'_>) -> RevisionPage {
    let RevisionInput { user, repo, revision, diff, reads, late, deadline, known, names, now_ms } = input;
    let changes = diff.map(file_changes).unwrap_or_default();
    let Diffs { diffs, files, added, removed, .. } = diffs(&changes, &reads, deadline);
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
        initials: initials(&names.of(&revision.created_by)),
        author: names.of(&revision.created_by),
        id: hex(&revision.signature),
        browse: browse_at(&repo, &revision.signature),
        committed: day_and_time(revision.timestamp, now_ms),
        merge: revision.parent_other.is_some(),
        parents,
        no_parent: revision.parent_self.is_none(),
        count: files.len(),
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

// ---------------------------------------------------------------- branches

/// What one branch row is built from: the branch, its head revision (the one its `latest` names)
/// and its movement from the default branch, when they were read.
pub(crate) struct BranchInput<'a> {
    pub(crate) branch: &'a Branch,
    pub(crate) head: Option<&'a Revision>,
    pub(crate) divergence: Option<Divergence>,
}

/// The open merge request, draft or not, whose source is a branch.
pub(crate) struct SourceOf {
    pub(crate) id: String,
    pub(crate) number: i64,
    pub(crate) draft: bool,
}

/// The open merge requests of a repository by source branch id hex, the newest when several, and whether the
/// reads held them all (no page past the first): a branch absent from a complete read has none.
#[derive(Default)]
pub(crate) struct OpenSources {
    pub(crate) by_branch: HashMap<String, SourceOf>,
    pub(crate) complete: bool,
}

/// A branch whose head revision is older than this is stale; one with a newer head is active.
pub(crate) const STALE_AFTER_MS: u64 = 30 * DAY_MS;

/// Whether a branch whose head revision is `head` is stale at `now_ms`: its head is older than [`STALE_AFTER_MS`].
pub(crate) fn stale(head: &Revision, now_ms: u64) -> bool {
    now_ms.saturating_sub(head.timestamp) > STALE_AFTER_MS
}

/// The segment of the branches page: every branch, the caller's (`Branch.creator`), the active or the stale ones
/// ([`stale`]); a branch nothing was pushed to is neither active nor stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Show {
    All,
    Mine,
    Active,
    Stale,
}

impl Show {
    /// The segment `?show=` names; any other text is [`Show::All`].
    pub(crate) fn parse(text: &str) -> Show {
        match text {
            "mine" => Show::Mine,
            "active" => Show::Active,
            "stale" => Show::Stale,
            _ => Show::All,
        }
    }

    /// What `?show=` carries for the segment; empty for [`Show::All`], which the URL leaves out.
    fn key(self) -> &'static str {
        match self {
            Show::All => "",
            Show::Mine => "mine",
            Show::Active => "active",
            Show::Stale => "stale",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Show::All => "All",
            Show::Mine => "Mine",
            Show::Active => "Active",
            Show::Stale => "Stale",
        }
    }
}

/// The counts the segments show over the branches the filter keeps. `mine` is none for a visitor not signed in (the
/// segment is not offered); `active` and `stale` are none when a head was not read within the budget (the segment is
/// shown without its count, never a wrong one).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BranchCounts {
    pub(crate) all: usize,
    pub(crate) mine: Option<usize>,
    pub(crate) active: Option<usize>,
    pub(crate) stale: Option<usize>,
    /// The Active and Stale segments are offered: the filter keeps few enough branches to read every head.
    pub(crate) aged: bool,
}

/// What the branches page is built from.
pub(crate) struct BranchesInput<'a> {
    pub(crate) user: Option<User>,
    pub(crate) repo: RepoView,
    pub(crate) default: &'a Branch,
    /// The rows of this page: at most [`BRANCH_PAGE`] of the branches the filter and the segment keep.
    pub(crate) inputs: &'a [BranchInput<'a>],
    /// The toolbar's filter on the branch name.
    pub(crate) query: &'a str,
    pub(crate) show: Show,
    pub(crate) counts: BranchCounts,
    /// How many branches the filter and the segment keep, and the place of this page's first among them.
    pub(crate) total: usize,
    pub(crate) from: usize,
    /// Branches an Active or Stale list leaves out because their head was not read.
    pub(crate) unread: usize,
    /// The branch listing was cut.
    pub(crate) cut: bool,
    /// The reads stopped at the page's deadline.
    pub(crate) late: bool,
    /// The account names of the heads' authors.
    pub(crate) names: &'a Names,
    /// The open merge requests of the repository; none when they were not read, so the page leaves the column out.
    pub(crate) merge_requests: Option<&'a OpenSources>,
    pub(crate) now_ms: u64,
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
    /// The compare page of this branch against the default branch; empty on the default row.
    compare_href: String,
    /// The new merge request form from this branch into the default branch; empty on the default row.
    new_href: String,
    /// The open merge request from this branch, shown instead of the new merge request form.
    merge_request: Option<RowMergeRequest>,
}

#[derive(Serialize)]
struct RowMergeRequest {
    href: String,
    number: i64,
    draft: bool,
}

/// One segment button: its label, its count when known, the list it links.
#[derive(Serialize)]
struct SegmentTab {
    label: &'static str,
    count: Option<String>,
    href: String,
    on: bool,
}

#[derive(Serialize)]
pub(crate) struct BranchesPage {
    title: &'static str,
    tab: &'static str,
    user: Option<User>,
    repo: RepoView,
    default_name: String,
    rows: Vec<BranchRow>,
    /// The filter as typed, and the segment the filter form keeps (empty for All).
    query: String,
    show: &'static str,
    segments: Vec<SegmentTab>,
    count: usize,
    /// How many branches the filter and the segment keep: "23", or "1000+" over a cut listing or a list that left
    /// unread branches out.
    total: String,
    previous: Option<String>,
    next: Option<String>,
    unread: usize,
    /// The Merge request column is drawn: the open merge requests were read.
    merge_column: bool,
    /// The read of the open merge requests held them all: a branch without one shows "none".
    merge_complete: bool,
    cut: bool,
    cap: &'static str,
    /// The reads stopped at the page's deadline: some branches are shown without their details.
    late: bool,
}

/// The bar width in pixels of a count: none for 0, growing with the count's magnitude up to 60.
fn bar(count: usize) -> u32 {
    if count == 0 { 0 } else { (3 + 8 * count.ilog2()).min(60) }
}

/// `count` as the page shows it: "23", or "23+" over a cut listing, which may hold more.
fn counted(count: usize, cut: bool) -> String {
    if cut { format!("{count}+") } else { count.to_string() }
}

/// The branches list at `base` filtered by `query`, on segment `show`, from its `from`th branch.
fn branches_href(base: &str, query: &str, show: Show, from: usize) -> String {
    let mut params = Vec::new();
    if !query.is_empty() {
        params.push(format!("q={}", query_value(query)));
    }
    if show != Show::All {
        params.push(format!("show={}", show.key()));
    }
    if from > 0 {
        params.push(format!("from={from}"));
    }
    if params.is_empty() { base.to_string() } else { format!("{base}?{}", params.join("&")) }
}

/// The branches page; ahead/behind are "since fork" (D11 Q15) and absent for a branch not forked
/// from the default branch. `late` when the reads stopped at the page's deadline.
pub(crate) fn branches(input: BranchesInput<'_>) -> BranchesPage {
    let BranchesInput {
        user,
        repo,
        default,
        inputs,
        query,
        show,
        counts,
        total,
        from,
        unread,
        cut,
        late,
        names,
        merge_requests,
        now_ms,
    } = input;
    let rows = inputs
        .iter()
        .map(|input| {
            let name = &input.branch.name;
            let is_default = input.branch.id == default.id;
            let (compare_href, new_href) = if is_default {
                (String::new(), String::new())
            } else {
                (
                    format!("{}/compare?base={}&head={}", repo.href, query_value(&default.name), query_value(name)),
                    format!("{}/mr/new?head={}", repo.href, query_value(name)),
                )
            };
            let merge_request = merge_requests
                .and_then(|known| known.by_branch.get(&hex(&input.branch.id)))
                .filter(|_| !is_default)
                .map(|mr| RowMergeRequest {
                    href: format!("{}/mr/{}", repo.href, segment(&mr.id)),
                    number: mr.number,
                    draft: mr.draft,
                });
            BranchRow {
                name: name.clone(),
                default: is_default,
                compare_href,
                new_href,
                merge_request,
                head: input.head.map(|r| Head {
                    number: r.number,
                    href: format!("{}/rev/{}", repo.href, hex(&r.signature)),
                    message: first_line(&r.commit_message).to_string(),
                    initials: initials(&names.of(&r.created_by)),
                    author: names.of(&r.created_by),
                    when: ago(r.timestamp, now_ms),
                }),
                ab: input.divergence.map(|d| Ab {
                    behind: d.behind.label(),
                    ahead: d.ahead.label(),
                    behind_width: bar(d.behind.revisions),
                    ahead_width: bar(d.ahead.revisions),
                }),
            }
        })
        .collect::<Vec<_>>();
    let base = format!("{}/branches", repo.href);
    let mut segments = vec![(Show::All, Some(counts.all))];
    if let Some(mine) = counts.mine {
        segments.push((Show::Mine, Some(mine)));
    }
    if counts.aged {
        segments.extend([(Show::Active, counts.active), (Show::Stale, counts.stale)]);
    }
    let segments = segments
        .into_iter()
        .map(|(segment, count)| SegmentTab {
            label: segment.label(),
            count: count.map(|count| counted(count, cut)),
            href: branches_href(&base, query, segment, 0),
            on: segment == show,
        })
        .collect();
    let previous = (from > 0).then(|| branches_href(&base, query, show, from.saturating_sub(BRANCH_PAGE)));
    let next = (from.saturating_add(rows.len()) < total).then(|| branches_href(&base, query, show, from.saturating_add(BRANCH_PAGE)));
    BranchesPage {
        title: "Branches",
        tab: "branches",
        default_name: default.name.clone(),
        query: query.to_string(),
        show: show.key(),
        segments,
        count: rows.len(),
        // An Active or Stale list that left branches out may hold more.
        total: counted(total, cut || unread > 0),
        previous,
        next,
        unread,
        merge_column: merge_requests.is_some(),
        merge_complete: merge_requests.is_some_and(|known| known.complete),
        cap: "1,000",
        rows,
        cut,
        late,
        user,
        repo,
    }
}

#[cfg(test)]
#[path = "pages_history_tests.rs"]
pub(crate) mod tests;
