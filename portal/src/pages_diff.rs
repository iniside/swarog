//! The diff of one page's changed files: a line diff by `similar` of the two sides of each under the D7 text rule, sizes
//! for a file that is not text, a picture for each side of an image pair, and the binary totals.

use std::time::{Duration, Instant};

use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType};
use serde::Serialize;
use similar::{ChangeTag, DiffTag, TextDiff};

use crate::diff_images::Picture;
use crate::lore::content::Content;
use crate::lore::history::Diff;
use crate::merge_request_pages::Thread;
use crate::pages::size;
use crate::pages_history::hex;

/// How many changed files of one revision the portal reads and diffs; the rest are only listed.
pub(crate) const MAX_DIFFS: usize = 20;
/// Lines of context around a change in a diff.
const CONTEXT: usize = 3;
/// The most diff rows one changed file shows; a file with more says its diff is too large.
pub(crate) const MAX_FILE_ROWS: usize = 2_000;
/// The most diff rows one revision page shows, its files together; past it a diff is too large.
pub(crate) const MAX_PAGE_ROWS: usize = 10_000;
/// How long the line diffs of one revision page may take together; a diff past it says it took too long.
pub(crate) const DIFF_TIME: Duration = Duration::from_secs(2);

/// What the portal read of one side of a changed file.
pub(crate) enum Read {
    /// The change has no content on this side (an added file's "before").
    None,
    Content(Content),
    /// A side of an image pair, whose content is not read.
    Image(Picture),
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
        Read::Image(_) | Read::Failed => None,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    picture: Option<Picture>,
}

#[derive(Serialize)]
pub(crate) struct LineForm {
    pub(crate) line: i64,
    pub(crate) side: String,
    pub(crate) hunk: usize,
    pub(crate) row: usize,
    pub(crate) body: String,
}

#[derive(Serialize)]
pub(crate) struct FileDiff {
    status: &'static str,
    pub(crate) path: String,
    add: String,
    del: String,
    /// "text", "asset", "unread", "large" (past a row cap) or "slow" (past the diff deadline).
    kind: &'static str,
    pub(crate) hunks: Vec<Hunk>,
    before: Option<SideView>,
    after: Option<SideView>,
    note: String,
    pub(crate) file: String,
    pub(crate) line_href: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) file_level: Vec<Thread>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) unplaced: Vec<Thread>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) form: Option<LineForm>,
    pub(crate) viewed: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) size_pair: bool,
    /// The file page, on an image past the diffed files: its row has no body.
    #[serde(skip_serializing_if = "Option::is_none")]
    open: Option<String>,
}

impl FileDiff {
    /// The file's lines or sizes were counted: not a side that was not read, nor a line diff past its caps.
    pub(crate) fn counted(&self) -> bool {
        matches!(self.kind, "text" | "asset")
    }

    /// "412 KB → 1.0 MB" for a changed asset, the one side's size for an added or removed one; empty for any other
    /// file, or when a side's size was not read.
    pub(crate) fn asset_size(&self) -> String {
        if self.kind != "asset" {
            return String::new();
        }
        let size = |side: &Option<SideView>| side.as_ref().map(|side| side.size.clone());
        match (size(&self.before), size(&self.after)) {
            (Some(Some(before)), Some(Some(after))) => format!("{before} → {after}"),
            (None, Some(Some(size))) | (Some(Some(size)), None) => size,
            _ => String::new(),
        }
    }
}

pub(crate) fn position(diff: &FileDiff, side: &str, line: i64) -> Option<(usize, usize)> {
    let line = usize::try_from(line).ok().filter(|line| *line > 0)?;
    diff.hunks.iter().enumerate().find_map(|(at, hunk)| {
        let row = hunk.rows.iter().position(|row| match side {
            "old" => row.old == Some(line),
            "new" => row.new == Some(line),
            _ => false,
        });
        row.map(|row| (at, row))
    })
}

pub(crate) fn row_of<'a>(diff: &'a mut FileDiff, side: &str, line: i64) -> Option<&'a mut DiffRow> {
    let (hunk, row) = position(diff, side, line)?;
    diff.hunks.get_mut(hunk)?.rows.get_mut(row)
}

#[derive(Serialize)]
pub(crate) struct FileRow {
    status: &'static str,
    path: String,
    add: String,
    del: String,
}

impl FileRow {
    /// Its status letter, path and added and removed text.
    pub(crate) fn parts(&self) -> (&'static str, &str, &str, &str) {
        (self.status, &self.path, &self.add, &self.del)
    }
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
        Read::Content(content) => Some(SideView {
            size: Some(size(content_size(content))),
            hash: change_hash.map(hex).unwrap_or_default(),
            picture: None,
        }),
        Read::Image(picture) => Some(SideView {
            size: picture.size.map(size),
            hash: change_hash.map(hex).unwrap_or_default(),
            picture: Some(picture.clone()),
        }),
        Read::Failed => Some(SideView {
            size: None,
            hash: change_hash.map(hex).unwrap_or_default(),
            picture: None,
        }),
    }
}

/// What the line diff of one file came to.
enum LineDiff {
    Shown {
        hunks: Vec<Hunk>,
        added: usize,
        removed: usize,
        rows: usize,
    },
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
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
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
    LineDiff::Shown {
        hunks,
        added,
        removed,
        rows,
    }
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
        file: change.path.clone(),
        line_href: String::new(),
        file_level: Vec::new(),
        unplaced: Vec::new(),
        form: None,
        viewed: "unknown",
        size_pair: false,
        open: None,
    };
    let only = |diff| Shown {
        diff,
        added: 0,
        removed: 0,
        rows: 0,
        sized: AssetSize::Text,
    };
    if matches!(from, Read::Failed) || matches!(to, Read::Failed) {
        let diff = base("unread", "The content of this file could not be read.".to_string());
        return Shown {
            sized: AssetSize::Unknown,
            ..only(diff)
        };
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
            LineDiff::Shown {
                hunks,
                added,
                removed,
                rows,
            } => {
                let mut shown = base("text", endings);
                shown.add = if added > 0 { format!("+{added}") } else { String::new() };
                shown.del = if removed > 0 {
                    format!("−{removed}")
                } else {
                    String::new()
                };
                shown.hunks = hunks;
                Shown {
                    diff: shown,
                    added,
                    removed,
                    rows,
                    sized: AssetSize::Text,
                }
            }
            given_up @ (LineDiff::TooLarge | LineDiff::TooSlow) => {
                let (before, after) = (old.lines().count(), new.lines().count());
                let (kind, why) = match given_up {
                    LineDiff::TooSlow => ("slow", "took too long to compute"),
                    _ => ("large", "is too large to show"),
                };
                only(base(
                    kind,
                    format!("This diff {why}. Lines before: {before}, after: {after}."),
                ))
            }
        };
    }
    let pictured = matches!(from, Read::Image(_)) || matches!(to, Read::Image(_));
    let note = match pictured {
        true => String::new(),
        false => "Binary file, or larger than 1 MiB. The portal compares sizes, not contents.".to_string(),
    };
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

/// The row of an image pair past the diffed files: its head, linking the file page of its newer side.
pub(crate) fn linked_row(change: &DiffChange, from: &Read, to: &Read) -> FileDiff {
    let mut diff = file_diff(change, from, to, Instant::now(), 0).diff;
    diff.open = match (to, from) {
        (Read::Image(picture), _) | (_, Read::Image(picture)) => Some(picture.open.clone()),
        _ => None,
    };
    diff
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
        Read::Image(picture) => picture.size,
        _ => None,
    };
    match (change.action(), sized(from), sized(to)) {
        (Action::Add, _, Some(after)) => AssetSize::Asset { grew: after, shrank: 0 },
        (Action::Delete, Some(before), _) => AssetSize::Asset {
            grew: 0,
            shrank: before,
        },
        (Action::Add | Action::Delete, _, _) => AssetSize::Unknown,
        // A modified file shows how much it grew or shrank.
        (_, Some(before), Some(after)) => AssetSize::Asset {
            grew: after.saturating_sub(before),
            shrank: before.saturating_sub(after),
        },
        _ => AssetSize::Unknown,
    }
}

/// `total` with one more file's `sized` added; none once a size is unknown.
fn add_size(total: Option<Binary>, sized: AssetSize) -> Option<Binary> {
    match (total, sized) {
        (Some(total), AssetSize::Text) => Some(total),
        (Some(total), AssetSize::Asset { grew, shrank }) => Some(Binary {
            files: total.files + 1,
            added: total.added + grew,
            removed: total.removed + shrank,
        }),
        _ => None,
    }
}

/// The binary totals of `changes` from what `reads` (in order) holds of their sides, the sizes alone with no line diff:
/// none when a change was not read or an asset's size is unknown, the same totals [`diffs`] gives.
pub(crate) fn binary(changes: &[&DiffChange], reads: &[(Read, Read)]) -> Option<Binary> {
    changes
        .iter()
        .enumerate()
        .try_fold(Binary::default(), |total, (index, change)| {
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
    binary
        .filter(|binary| binary.files > 0)
        .map(|Binary { added, removed, .. }| BinaryView {
            added: size(added),
            removed: size(removed),
        })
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
                let Shown {
                    diff: shown,
                    added: a,
                    removed: d,
                    rows: r,
                    sized,
                } = file_diff(change, from, to, deadline, max_rows);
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
                files.push(FileRow {
                    status: status(change),
                    path,
                    add,
                    del,
                })
            }
        }
    }
    Diffs {
        diffs,
        files,
        added,
        removed,
        binary,
    }
}
