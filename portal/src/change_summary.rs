//! What merging one branch into another brings in: `source`'s revisions since it forked from `target`, the revisions of
//! `target` that `source` does not hold, and the files changed since the merge base of the two with their lines and
//! asset sizes. The compare page
//! reads it through [`changes`] and draws it in full; the new merge request form reads it under
//! [`SUMMARY_TIME`] and draws the [`Summary`] of it. A part that was not read is absent or marked "+", never
//! zero.

use std::collections::HashSet;
use std::time::Duration;

use lore_wire::lore::model::v1::Branch;
use serde::Serialize;
use tokio::time::Instant;
use tonic::codegen::Bytes;

use crate::browse_pages::COUNT_BUDGET;
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::history::{Count, History, HistoryQuery, RevisionRef, HISTORY_PAGE};
use crate::merge_request_files::{build_by, compare_contents, Built, Shown};
use crate::merge_request_revisions::source_history;
use crate::pages_diff::{binary_view, BinaryView, Diffs};
use crate::read_budget;

/// The one deadline of the form's whole summary: history, diff, contents and line diffs.
pub(crate) const SUMMARY_TIME: Duration = Duration::from_secs(3);

/// The files the form's summary names.
const SUMMARY_FILES: usize = 10;

pub(crate) struct Changes {
    /// `source`'s revisions since the fork point, along its branch without one.
    pub(crate) history: Option<History>,
    /// [`behind`]; none without a fork point.
    pub(crate) behind: Option<Count>,
    pub(crate) files: Option<Shown>,
}

/// `read` by `by` when there is a deadline; a read that fails or misses it is logged, marks the page partial and is
/// none.
async fn bounded<T, E: std::fmt::Display>(
    by: Option<Instant>,
    what: &str,
    read: impl std::future::Future<Output = Result<T, E>>,
) -> Option<T> {
    match by {
        Some(by) => read_budget::by(by, what, read).await,
        None => read.await.map_err(|error| read_budget::failed(what, &error)).ok(),
    }
}

/// The [`Changes`] of `source` into `target`, read at once, each failing alone. `fork` is `source`'s fork point
/// from `target`; without it the history is read only for a page that `lists` the revisions, since it counts nothing
/// "ahead"; such a page also shows every file's size, another the first [`SUMMARY_FILES`]. The diff starts at the merge
/// base of the two, so a `target` merged into `source` adds none of its files; without a common history it starts at
/// `target`'s latest revision. The content reads stop at `contents_by`; with `all_by` the history, the merge base, the
/// diff and the line diffs end by it too.
pub(crate) async fn changes(
    repo: &Repo<'_>,
    target: &Branch,
    source: &Branch,
    fork: Option<Bytes>,
    lists: bool,
    contents_by: Instant,
    all_by: Option<Instant>,
) -> Changes {
    let forked = fork.is_some();
    let what = format!("the revisions of {:?}", source.name);
    let history = async {
        let read = source_history(repo, Some(source), source.latest.clone(), fork.clone());
        match lists || forked {
            true => bounded(all_by, &what, read).await,
            false => None,
        }
    };
    let base = async {
        let what = format!("the merge base of {:?} and {:?}", target.name, source.name);
        let read = repo.merge_base(target.latest.clone(), source.latest.clone());
        bounded(all_by, &what, read).await
    };
    // The files wait for the merge base alone, so a late history leaves them.
    let files = async {
        let base = base.await;
        // A merge base that was not read leaves the files out: the diff from another revision would show wrong ones.
        let Some(found) = &base else {
            return (base, None);
        };
        let from = found.clone().unwrap_or_else(|| target.latest.clone());
        let what = format!("the diff of {:?} from {:?}", source.name, target.name);
        let shown = async {
            let read = repo.diff(
                RevisionRef::Signature(from.clone()),
                RevisionRef::Signature(source.latest.clone()),
            );
            let diff = bounded(all_by, &what, read).await?;
            let ends = (from, source.latest.clone());
            let sized = if lists { usize::MAX } else { SUMMARY_FILES };
            let compared = compare_contents(repo, diff, ends, sized, contents_by).await;
            build_by(compared, all_by)
                .await
                .map_err(|error| read_budget::failed(&what, &error))
                .ok()
        };
        let shown = shown.await;
        (base, shown)
    };
    let (history, (base, files)) = tokio::join!(history, files);
    let moved = async {
        let (fork, base, history) = (fork?, base??, history.as_ref()?);
        let what = format!("how far {:?} moved past {:?}", target.name, source.name);
        let budget = Instant::now() + COUNT_BUDGET;
        let by = all_by.map_or(budget, |all_by| all_by.min(budget));
        let read = behind(repo, target.latest.clone(), base, fork, history);
        read_budget::by(by, &what, read).await
    };
    let behind = moved.await;
    Changes { history, behind, files }
}

/// The revisions of a target, from its latest, that a source does not hold, counted back to the first one it does:
/// one history walk back to `fork`, the source's fork point, cut at the merge base `base` or at a revision the source
/// merged in, as its history back to the fork, `source`, names it. A walk can only be told to stop at one revision, and
/// a merge base that reached the target through a merge is not on the chain the walk follows.
pub(crate) async fn behind(
    repo: &Repo<'_>,
    target_latest: Bytes,
    base: Bytes,
    fork: Bytes,
    source: &History,
) -> Result<Count, BrowseError> {
    let query = HistoryQuery {
        source: Some(target_latest),
        target: Some(fork),
        limit: HISTORY_PAGE,
        ..Default::default()
    };
    Ok(not_held(&repo.history(query).await?, &base, source))
}

/// The cut of [`behind`]: how many of `history`, the target's walk, come before the first revision the source holds.
pub(crate) fn not_held(history: &History, base: &Bytes, source: &History) -> Count {
    let merged_in: HashSet<&Bytes> = source
        .revisions
        .iter()
        .filter_map(|r| r.parent_other.as_ref())
        .collect();
    let held = history
        .revisions
        .iter()
        .position(|r| r.id == *base || merged_in.contains(&r.id));
    match held {
        Some(revisions) => Count { revisions, more: false },
        None => Count {
            revisions: history.revisions.len(),
            more: history.more,
        },
    }
}

#[derive(Serialize)]
struct SummaryFile {
    status: &'static str,
    path: String,
    add: String,
    del: String,
    /// An asset's size, "412 KB → 1.0 MB" for a changed one; empty for a file counted in lines.
    size: String,
}

/// The form's Change summary panel.
#[derive(Default, Serialize)]
pub(crate) struct Summary {
    /// Nothing could be read: the panel says so.
    unread: bool,
    /// "3 ahead, 0 behind"; "100+" past a walk's page. Empty without a fork point or a read history.
    revisions: String,
    /// "4 files", "200+ files" for a cut diff; empty when the diff was not read.
    files: String,
    /// "+38" and "−9", each with "+" behind it when not every file was counted; both empty when there is no line
    /// count to show.
    added: String,
    removed: String,
    binary: Option<BinaryView>,
    rows: Vec<SummaryFile>,
    foot: String,
}

/// `number` with thousands separated: 4310 is "4,310".
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The [`Summary`] of `changes`; `forked` says `source` has a fork point, without which "ahead" means nothing.
pub(crate) fn summary(changes: Changes, forked: bool) -> Summary {
    let Changes { history, behind, files } = changes;
    if history.is_none() && files.is_none() {
        return Summary {
            unread: true,
            ..Summary::default()
        };
    }
    let mut shown = Summary::default();
    if let Some(history) = history.filter(|_| forked) {
        let ahead = Count {
            revisions: history.revisions.len(),
            more: history.more,
        }
        .label();
        shown.revisions = match behind {
            Some(behind) => format!("{ahead} ahead, {} behind", behind.label()),
            None => format!("{ahead} ahead"),
        };
    }
    let Some(Shown {
        built:
            Built {
                diffs:
                    Diffs {
                        diffs,
                        files,
                        added,
                        removed,
                        binary,
                    },
                count,
                ..
            },
        cut,
        ..
    }) = files
    else {
        return shown;
    };
    let plus = |more: bool| if more { "+" } else { "" };
    // A cut diff whose kept changes hold no file has no count to show.
    if count > 0 || !cut {
        shown.files = format!(
            "{}{} {}",
            grouped(count),
            plus(cut),
            if count == 1 && !cut { "file" } else { "files" }
        );
    }
    let uncounted = cut || count > diffs.len() || diffs.iter().any(|diff| !diff.counted());
    if !uncounted || added > 0 || removed > 0 {
        let line = |sign: &str, n: usize| {
            if uncounted && n == 0 {
                String::new()
            } else {
                format!("{sign}{}{}", grouped(n), plus(uncounted))
            }
        };
        shown.added = line("+", added);
        shown.removed = line("−", removed);
    }
    let sizes_unread = binary.is_none() || cut;
    shown.binary = binary_view(binary).filter(|_| !cut);
    shown.rows = files
        .iter()
        .take(SUMMARY_FILES)
        .enumerate()
        .map(|(at, file)| {
            let (status, path, add, del) = file.parts();
            let size = diffs.get(at).map(|diff| diff.asset_size()).unwrap_or_default();
            SummaryFile {
                status,
                path: path.to_string(),
                add: add.to_string(),
                del: del.to_string(),
                size,
            }
        })
        .collect();
    let mut foot = Vec::new();
    if count > shown.rows.len() || cut {
        foot.push("The first files only.");
    }
    let marked = cut || (uncounted && (added > 0 || removed > 0));
    match (marked, sizes_unread) {
        (true, true) => foot.push(
            "\"+\" marks a count that was cut; the total binary change is left out because not every size was read.",
        ),
        (true, false) => foot.push("\"+\" marks a count that was cut."),
        (false, true) => foot.push("The total binary change is left out because not every size was read."),
        (false, false) => {}
    }
    shown.foot = foot.join(" ");
    shown
}
