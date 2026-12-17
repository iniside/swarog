//! The compare page, `GET /r/{id}/compare?base=&head=`: what merging branch `head` into branch `base` would bring.
//! Both names resolve to their branches' latest revisions here in the portal (the wire names revisions by signature);
//! the page shows whether `head` merges into `base` cleanly (I8: a cut or failed diff is unknown, any conflict,
//! linked content's included, is conflicts), the files changed since `head` forked from `base` (from `base`'s latest
//! without a fork point, and the page says so) and `head`'s revisions since then. A missing `base` is the
//! repository's default branch; a missing `head` is a branch picker. A branch that is not there or a read that
//! failed is a notice on the page, never an error page; only a repository the user cannot read is.

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use lore_wire::lore::model::v1::Branch;
use serde::{Deserialize, Serialize};
use tonic::codegen::Bytes;

use crate::branch_names::picker_names;
use crate::browse_pages::{failed, now_ms, open_counting, page, signed_in, COUNT_BUDGET};
use crate::history_pages::READS_TIME;
use crate::lock_rows::{changed, held_within};
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::history::{Count, HistoryQuery, HISTORY_PAGE};
use crate::lore::{BranchQuery, RepositoryId};
use crate::merge_box::{merge_diff, Mergeability, Mergeable, Unknown};
use crate::merge_request_files::{build, compare_from, Built, Shown};
use crate::merge_request_pages::query_value;
use crate::merge_request_revisions::{authors, fork_of, rows, source_history, Row};
use crate::pages_history::{binary_view, BinaryView, Diffs, FileDiff, FileRow, DIFF_CAP_LABEL, MAX_DIFFS};
use crate::read_budget;
use crate::session::Session;
use crate::views::{Accounts, User};
use crate::Portal;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/compare", get(view))
}

/// The two branch names; an empty one is missing.
#[derive(Default, Deserialize)]
#[serde(default)]
struct CompareParams {
    base: String,
    head: String,
}

/// A branch the page links to from its picker.
#[derive(Serialize)]
struct Pick {
    name: String,
    href: String,
}

/// Whether `head` merges into `base`: the compare bar draws it as a badge, its words and tone from
/// `templates/mergeability-text.html`.
#[derive(Serialize)]
struct Merge {
    target: String,
    #[serde(flatten)]
    mergeable: Mergeable,
}

#[derive(Default, Serialize)]
struct ComparePage {
    title: String,
    user: Option<User>,
    repo_name: String,
    repo_href: String,
    base: String,
    head: String,
    /// Why a side shows no branch: "missing" when the repository has no branch of that name, "failed" when it could
    /// not be read; empty when it was read.
    base_notice: &'static str,
    head_notice: &'static str,
    /// The Base and Head pickers' branch names, the default branch first.
    names: Vec<String>,
    /// The repository lists more branches than `names` holds: the pickers are free-text inputs.
    names_cut: bool,
    /// No head was named: the branches to compare with `base`.
    picker: Option<Vec<Pick>>,
    /// The repository lists more branches than the picker shows.
    picker_cut: bool,
    /// `base` and `head` name the same branch.
    same: bool,
    swap: String,
    /// The merge request form for these branches, when both were read and differ.
    create: String,
    /// Both branches were read and differ: the page shows the comparison.
    compared: bool,
    merge: Option<Merge>,
    /// `head`'s revisions since it forked from `base` (the Revisions panel's count) and `base`'s since then ("100+"
    /// past a walk's page); both none when `head` did not fork from `base`, the history failed, or the behind walk
    /// failed or missed [`COUNT_BUDGET`].
    ahead: Option<String>,
    behind: Option<String>,
    /// The asset files' size totals; none when there is no asset file or a size is not known.
    binary: Option<BinaryView>,
    /// The distinct authors of the revisions listed ("3+" when the walk had more); none when the history failed.
    contributors: Option<String>,
    /// The badge for the files others hold locks on that the merge changes; none when none is locked or the locks
    /// were not read in time.
    locked: Option<String>,
    /// The diff could not be read: the page says so in place of the files.
    files_failed: bool,
    /// `head` has no fork point from `base`: the diff starts at `base`'s latest revision.
    fork_unknown: bool,
    count: usize,
    added: usize,
    removed: usize,
    files: Vec<FileRow>,
    sections: Vec<FileDiff>,
    undiffed: usize,
    late: bool,
    max_diffs: usize,
    cut: bool,
    cap: &'static str,
    /// The history could not be read: the page says so in place of the revisions.
    history_failed: bool,
    rows: Vec<Row>,
    /// How many revisions the page lists: "3", or "100+" when the walk had more.
    revisions: String,
}

/// The branch named `name`, or the notice its side shows.
fn resolved(read: Result<Branch, BrowseError>, name: &str) -> Result<Branch, &'static str> {
    match read {
        Ok(branch) => Ok(branch),
        Err(BrowseError::NotFound) => Err("missing"),
        Err(error) => {
            read_budget::failed(&format!("the branch {name:?}"), &error);
            Err("failed")
        }
    }
}

async fn view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    params: Result<Query<CompareParams>, QueryRejection>,
) -> Response {
    let CompareParams { base, head } = params.map(|Query(params)| params).unwrap_or_default();
    let opened = match open_counting(&portal, Some(&session), &id, false).await {
        Ok(opened) => opened,
        Err(error) => return failed(&portal, Some(&session), &error).await,
    };
    let base = if base.is_empty() {
        opened.default_branch.name.clone()
    } else {
        base
    };
    let view = opened.view(&portal);
    let repo_href = view.href;
    let href = |base: &str, head: &str| {
        format!(
            "{repo_href}/compare?base={}&head={}",
            query_value(base),
            query_value(head)
        )
    };
    let names = picker_names(&opened.default_branch, &opened.branches.entries);
    let mut model = ComparePage {
        title: format!("Compare · {}", view.name),
        names,
        names_cut: opened.branches.cut,
        user: signed_in(&portal, Some(&session)).await,
        repo_name: view.name,
        swap: if head.is_empty() {
            String::new()
        } else {
            href(&head, &base)
        },
        max_diffs: MAX_DIFFS,
        cap: DIFF_CAP_LABEL,
        ..ComparePage::default()
    };
    if head.is_empty() || head == base {
        let listed =
            base == opened.default_branch.name || opened.branches.entries.iter().any(|branch| branch.name == base);
        model.base_notice = match (listed, opened.branches.cut) {
            (true, _) => "",
            (false, false) => "missing",
            (false, true) => resolved(opened.repo.branch(BranchQuery::Name(base.clone())).await, &base)
                .err()
                .unwrap_or(""),
        };
        // A base that is not there or could not be read has nothing to pick against or to be the same as: the page
        // shows only its notice.
        let found = model.base_notice.is_empty();
        if found && head.is_empty() {
            let branches = opened.branches.entries.iter().filter(|branch| branch.name != base);
            let picks = branches.map(|branch| Pick {
                name: branch.name.clone(),
                href: href(&base, &branch.name),
            });
            model.picker = Some(picks.collect());
            model.picker_cut = opened.branches.cut;
        } else if found {
            model.same = true;
        }
    } else {
        let repo = &opened.repo;
        let (base_read, head_read) = tokio::join!(
            repo.branch(BranchQuery::Name(base.clone())),
            repo.branch(BranchQuery::Name(head.clone()))
        );
        match (resolved(base_read, &base), resolved(head_read, &head)) {
            (Ok(target), Ok(source)) => {
                model.create = format!(
                    "{repo_href}/mr/new?base={}&head={}",
                    query_value(&base),
                    query_value(&head)
                );
                let accounts = opened.accounts(&portal, Some(&session)).await;
                let repository = RepositoryId::parse(&id);
                let locks = Locks {
                    portal: &portal,
                    session: &session,
                    repository: repository.as_ref(),
                };
                model = compared(repo, &accounts, &target, &source, &repo_href, locks, model).await;
            }
            (target, source) => {
                model.base_notice = target.err().unwrap_or("");
                model.head_notice = source.err().unwrap_or("");
            }
        }
    }
    let model = ComparePage {
        base,
        head,
        repo_href,
        ..model
    };
    page(&portal, "compare.html", &model)
}

/// Where the compare page reads the locks on its head branch.
struct Locks<'a> {
    portal: &'a Portal,
    session: &'a Session,
    repository: Option<&'a RepositoryId>,
}

/// `model` with the comparison of `source` into `target`: the mergeability diff, the files diff with its content reads,
/// one history read and the locks on `source`, all at once, each failing alone; the locks kept to the paths the merge
/// changes.
async fn compared(
    repo: &Repo<'_>,
    accounts: &Accounts<'_>,
    target: &Branch,
    source: &Branch,
    repo_href: &str,
    locks: Locks<'_>,
    model: ComparePage,
) -> ComparePage {
    let deadline = tokio::time::Instant::now() + READS_TIME;
    let fork = fork_of(source, target);
    let forked = fork.is_some();
    let from = fork.clone().unwrap_or_else(|| target.latest.clone());
    let files = async { build(compare_from(repo, from, source.latest.clone(), forked, deadline).await?).await };
    let held = async {
        let repository = locks.repository?;
        held_within(locks.portal, locks.session, repository, &source.name).await
    };
    let (merged, files, history, held, behind) = tokio::join!(
        merge_diff(repo, target.latest.clone(), source.latest.clone()),
        files,
        source_history(repo, Some(source), source.latest.clone(), fork.clone()),
        held,
        behind_within(repo, target, fork),
    );
    let (mergeability, changed) = match merged {
        Ok(diff) => (Mergeability::of(&diff), changed(&diff)),
        Err(error) => {
            read_budget::failed(
                &format!("the mergeability of {:?} into {:?}", source.name, target.name),
                &error,
            );
            (Mergeability::Unknown(Unknown::Failed), None)
        }
    };
    let model = ComparePage {
        compared: true,
        fork_unknown: !forked,
        merge: Some(Merge {
            target: target.name.clone(),
            mergeable: Mergeable::from(mergeability),
        }),
        locked: held.and_then(|held| held.on(changed.as_ref()).badge()),
        ..model
    };
    let model = match history {
        Ok(history) => {
            let revisions = Count {
                revisions: history.revisions.len(),
                more: history.more,
            }
            .label();
            let names = authors(accounts, &history).await;
            let distinct = history
                .revisions
                .iter()
                .map(|revision| revision.created_by.as_str())
                .collect::<HashSet<_>>();
            let contributors = Some(
                Count {
                    revisions: distinct.len(),
                    more: history.more,
                }
                .label(),
            );
            // Ahead is the Revisions panel's count; the strip shows it only beside a behind count.
            let ahead = behind.is_some().then(|| revisions.clone());
            let behind = behind.map(|behind| behind.label());
            let rows = rows(&history, repo_href, &names, now_ms());
            ComparePage {
                rows,
                revisions,
                contributors,
                ahead,
                behind,
                ..model
            }
        }
        Err(error) => {
            read_budget::failed(&format!("the revisions of {:?}", source.name), &error);
            ComparePage {
                history_failed: true,
                ..model
            }
        }
    };
    match files {
        Ok(Shown {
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
            late,
            cut,
            ..
        }) => {
            let undiffed = count.saturating_sub(diffs.len());
            let binary = binary_view(binary);
            ComparePage {
                count,
                added,
                removed,
                files,
                sections: diffs,
                undiffed,
                late,
                cut,
                binary,
                ..model
            }
        }
        Err(error) => {
            read_budget::failed(&format!("the diff of {:?} from {:?}", source.name, target.name), &error);
            ComparePage {
                files_failed: true,
                ..model
            }
        }
    }
}

/// `target`'s revisions since `fork`, `head`'s fork point from it, walked from `target`'s latest within
/// [`COUNT_BUDGET`]; none without a fork point, or when the walk failed or ran late, so the page leaves the strip's
/// ahead and behind out, and the page is marked partial; no fork point is an answer, not a miss.
async fn behind_within(repo: &Repo<'_>, target: &Branch, fork: Option<Bytes>) -> Option<Count> {
    let fork = fork?;
    let query = HistoryQuery {
        source: Some(target.latest.clone()),
        target: Some(fork),
        limit: HISTORY_PAGE,
        ..Default::default()
    };
    let what = format!("how far {:?} moved since the fork", target.name);
    let history = read_budget::within(COUNT_BUDGET, &what, repo.history(query)).await?;
    Some(Count {
        revisions: history.revisions.len(),
        more: history.more,
    })
}

#[cfg(test)]
#[path = "compare_pages_tests.rs"]
mod tests;
