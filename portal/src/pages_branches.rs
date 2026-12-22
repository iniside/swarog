//! The view model of the branches page and how it is built from what the Lore client answered.

use std::collections::HashMap;

use lore_wire::lore::model::v1::Branch;
use lore_wire::lore::thin_client::v1::Revision;
use serde::Serialize;

use crate::confirm_dialog::confirm_href;
use crate::gateway::review::{MergedSource, MAX_BRANCH_DELETIONS};
use crate::lore::history::Divergence;
use crate::merge_request_pages::query_value;
use crate::pages::{ago, RepoView};
use crate::pages_history::{first_line, hex, DAY_MS};
use crate::review_pages::segment;
use crate::source_branch::{rev, Notice, Outcome, Segment};
use crate::views::{initials, Names, User};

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
    /// The rows of this page: at most [`crate::pages_history::BRANCH_PAGE`] of the branches the filter and the segment keep.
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
    /// The latest merged merge request of each row's branch, by branch id hex; none when not read.
    pub(crate) merged: Option<&'a HashMap<String, MergedSource>>,
    /// The caller may delete branches here: `write` on the repository, read as that user.
    pub(crate) may_delete: bool,
    /// The page was asked with the delete confirmation open.
    pub(crate) confirm: bool,
    /// What a bulk delete answered, or why it was not made.
    pub(crate) result: Option<ResultPanel>,
    pub(crate) notice: Option<Notice>,
    pub(crate) now_ms: u64,
}

/// The dialog that confirms the bulk delete, and `?confirm=` naming it.
pub(crate) const DELETE_MERGED_DIALOG: &str = "delete-merged";

/// The latest merged merge request of a row's branch.
#[derive(Serialize)]
struct RowMerged {
    href: String,
    number: i64,
    /// The branch moved past the merged revision.
    moved: bool,
}

/// A branch the confirmation lists.
#[derive(Serialize)]
struct Deletable {
    merge_request: String,
    name: String,
    id: String,
    head: String,
    number: i64,
}

#[derive(Serialize)]
struct DeleteDialog {
    href: String,
    action: String,
    cancel: String,
    open: bool,
    rows: Vec<Deletable>,
}

/// The answer of a bulk delete, a row per branch asked.
#[derive(Serialize)]
pub(crate) struct ResultPanel {
    pub(crate) title: String,
    pub(crate) rows: Vec<ResultRow>,
    /// How to bring the deleted branches back; empty when none was deleted.
    pub(crate) restore: Vec<Segment>,
}

#[derive(Serialize)]
pub(crate) struct ResultRow {
    pub(crate) name: String,
    #[serde(flatten)]
    pub(crate) outcome: Outcome,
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
    /// The merged merge request, shown when no open one is.
    merged: Option<RowMerged>,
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
    /// The Delete merged branches button and its dialog, for a caller who may delete.
    delete: Option<DeleteDialog>,
    result: Option<ResultPanel>,
    notice: Option<Notice>,
    /// The read of the open merge requests held them all: a branch without one shows "none".
    merge_complete: bool,
    cut: bool,
    cap: &'static str,
    /// The reads stopped at the page's deadline: some branches are shown without their details.
    late: bool,
}

/// The bar width in pixels of a count: none for 0, growing with the count's magnitude up to 60.
fn bar(count: usize) -> u32 {
    if count == 0 {
        0
    } else {
        (3 + 8 * count.ilog2()).min(60)
    }
}

/// `count` as the page shows it: "23", or "23+" over a cut listing, which may hold more.
fn counted(count: usize, cut: bool) -> String {
    if cut {
        format!("{count}+")
    } else {
        count.to_string()
    }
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
    if params.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", params.join("&"))
    }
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
        merged,
        may_delete,
        confirm,
        result,
        notice,
        now_ms,
    } = input;
    let mut deletable = Vec::new();
    let rows = inputs
        .iter()
        .map(|input| {
            let name = &input.branch.name;
            let is_default = input.branch.id == default.id;
            let (compare_href, new_href) = if is_default {
                (String::new(), String::new())
            } else {
                (
                    format!(
                        "{}/compare?base={}&head={}",
                        repo.href,
                        query_value(&default.name),
                        query_value(name)
                    ),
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
            let source = merged
                .and_then(|merged| merged.get(&hex(&input.branch.id)))
                .filter(|_| !is_default);
            let moved = source.is_some_and(|m| !hex(&input.branch.latest).eq_ignore_ascii_case(&m.source_head));
            if let Some(m) = source.filter(|m| !moved && m.in_use_by == 0) {
                if deletable.len() < MAX_BRANCH_DELETIONS {
                    deletable.push(Deletable {
                        merge_request: m.merge_request_id.clone(),
                        name: name.clone(),
                        id: hex(&input.branch.id),
                        head: rev(&m.source_head),
                        number: m.number,
                    });
                }
            }
            let row_merged = source.filter(|_| merge_request.is_none()).map(|m| RowMerged {
                href: format!("{}/mr/{}", repo.href, segment(&m.merge_request_id)),
                number: m.number,
                moved,
            });
            // A merged branch still where it was merged has nothing new to ask a merge for.
            let new_href = match &row_merged {
                Some(row) if !row.moved => String::new(),
                _ => new_href,
            };
            BranchRow {
                merged: row_merged,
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
    let previous = (from > 0).then(|| {
        branches_href(
            &base,
            query,
            show,
            from.saturating_sub(crate::pages_history::BRANCH_PAGE),
        )
    });
    let next = (from.saturating_add(rows.len()) < total).then(|| {
        branches_href(
            &base,
            query,
            show,
            from.saturating_add(crate::pages_history::BRANCH_PAGE),
        )
    });
    let delete = (may_delete && merged.is_some()).then(|| {
        let href = branches_href(&base, query, show, from);
        let with = |path: &str| match href.split_once('?') {
            Some((_, params)) => format!("{path}?{params}"),
            None => path.to_string(),
        };
        DeleteDialog {
            action: with(&format!("{base}/delete-merged")),
            href: confirm_href(&href, DELETE_MERGED_DIALOG),
            cancel: href,
            open: confirm,
            rows: deletable,
        }
    });
    BranchesPage {
        delete,
        result,
        notice,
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
        merge_column: merge_requests.is_some() || merged.is_some(),
        merge_complete: merge_requests.is_some_and(|known| known.complete),
        cap: "1,000",
        rows,
        cut,
        late,
        user,
        repo,
    }
}
