//! The locks on a branch as the merge box, the compare page, the new merge request form and the files page show them:
//! one `lorehub.locks` page of the branch, the viewer's own apart from those others hold, kept to the paths a diff changes.

use std::collections::HashSet;

use serde::Serialize;

use crate::browse_pages::COUNT_BUDGET;
use crate::gateway::{is_mine, Lock, LockPage, OpError, LOCK_PAGE};
use crate::lore::history::Diff;
use crate::lore::linked::under;
use crate::lore::{LoreError, RepositoryId};
use crate::merge_request_pages::token;
use crate::read_budget;
use crate::session::Session;
use crate::views::initials;
use crate::Portal;

/// The first page of the locks on a branch, split by holder.
pub(crate) struct Held {
    pub(crate) others: Vec<Lock>,
    /// The locks `session`'s user holds, kept to the same paths as `others`.
    pub(crate) mine: Vec<Lock>,
    /// The branch holds more locks than the one page read.
    pub(crate) more: bool,
    /// `others` and `mine` hold every lock on the branch, not only those on the paths the merge changes: the diff was
    /// cut short or not read.
    pub(crate) whole_branch: bool,
}

impl Held {
    /// Keeps the locks on a path in `changed` or under one (a changed directory or link mount); with no `changed`,
    /// keeps them all and says so.
    pub(crate) fn on(mut self, changed: Option<&HashSet<String>>) -> Held {
        match changed {
            Some(changed) => {
                let on_changed = |lock: &Lock| {
                    let path = lock.path.trim_start_matches('/');
                    changed.contains(path) || changed.iter().any(|changed| under(path, changed))
                };
                self.others.retain(on_changed);
                self.mine.retain(on_changed);
            }
            None => self.whole_branch = true,
        }
        self
    }

    /// The compare page's badge for the locks others hold: "1 file locked by bob", "3 files locked by others" ("3+"
    /// when the branch holds more than the page read), " on the branch" when they are not kept to the changed files;
    /// none when others hold none.
    pub(crate) fn badge(&self) -> Option<String> {
        let n = self.others.len();
        if n == 0 {
            return self
                .more
                .then(|| format!("Files past the first {LOCK_PAGE} locks may be locked by others"));
        }
        let count = if self.more {
            format!("{n}+ files")
        } else {
            plural(n, "file", "files")
        };
        let mut names = self.others.iter().map(|lock| lock.owner_handle.as_str());
        let first = names.next().unwrap_or_default();
        let one = !first.is_empty() && names.all(|name| name == first);
        let who = if one { first } else { "others" };
        let scope = if self.whole_branch { " on the branch" } else { "" };
        Some(format!("{count} locked by {who}{scope}"))
    }
}

/// The paths `diff` changes in this repository (changes and both halves of each conflict, with the paths they moved
/// from, link mounts, the paths no kept entry names), each without a leading `/` and none empty; `None` for a diff
/// cut short, whose changed paths are not all known.
pub(crate) fn changed(diff: &Diff) -> Option<HashSet<String>> {
    if diff.cut {
        return None;
    }
    let conflicts = diff
        .conflicts
        .iter()
        .flat_map(|conflict| conflict.change_from.iter().chain(&conflict.change_to));
    let entries = diff.changes.iter().chain(conflicts);
    let entries = entries.flat_map(|change| [change.path.as_str(), change.path_from.as_str()]);
    let links = diff.links.iter().map(|change| change.link.path.as_str());
    let paths = entries.chain(links).chain(diff.other_paths.iter().map(String::as_str));
    Some(
        paths
            .map(|path| path.trim_start_matches('/'))
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// The paths a merge changes ([`changed`] of [`MergeDiff::changes`]); `None` when they are not all known, a read of
/// them that failed also marking the page partial.
pub(crate) fn merged_paths(changes: &Result<Diff, LoreError>) -> Option<HashSet<String>> {
    match changes {
        Ok(diff) => changed(diff),
        Err(error) => {
            read_budget::failed("the files the merge changes", error);
            None
        }
    }
}

/// The first page of the locks on branch `branch` of `repository` read with `bearer` (none: `lorehub.publicLocks`),
/// those the user `viewer` holds apart (none: a visitor, who holds none); none when the
/// branch was not read, since `lorehub.locks` names a branch by name, or when the page could not be read, which marks the
/// page partial ([`read_budget::failed`]; a branch not read was the miss of the read that named it).
pub(crate) async fn held(
    portal: &Portal,
    viewer: Option<&str>,
    bearer: Option<&str>,
    repository: &RepositoryId,
    branch: Option<&str>,
) -> Option<Held> {
    let Some(branch) = branch else {
        tracing::warn!("the locks on a branch could not be read: the branch was not read");
        return None;
    };
    let page: Result<LockPage, OpError> = portal.gateway.locks(bearer, repository, branch, "").await;
    match page {
        Ok(page) => {
            let (mine, others): (Vec<Lock>, Vec<Lock>) = page
                .locks
                .into_iter()
                .partition(|lock| viewer.is_some_and(|viewer| is_mine(lock, viewer)));
            Some(Held {
                others,
                mine,
                more: !page.next.is_empty(),
                whole_branch: false,
            })
        }
        Err(error) => {
            read_budget::failed(&format!("the locks on {branch:?}"), &error);
            None
        }
    }
}

/// [`held`] for a page that shows the locks beside reads of its own (the compare page, the new merge request form):
/// within [`COUNT_BUDGET`], none when the read fails or runs late, so the page leaves them out, never shows none, and
/// is marked partial.
pub(crate) async fn held_within(
    portal: &Portal,
    session: &Session,
    repository: &RepositoryId,
    branch: &str,
) -> Option<Held> {
    let token = token(session).await;
    let read = held(portal, Some(&session.user_id), Some(&token), repository, Some(branch));
    read_budget::in_time(COUNT_BUDGET, &format!("the locks on {branch:?}"), read)
        .await
        .flatten()
}

/// One lock as a page lists it, by its holder's handle, never an id.
#[derive(Serialize)]
pub(crate) struct HeldRow {
    pub(crate) path: String,
    /// Empty for a holder accounts does not know.
    pub(crate) handle: String,
    pub(crate) initials: String,
    pub(crate) when: String,
    /// Lore holds the lock past its stale age.
    pub(crate) stale: bool,
}

impl HeldRow {
    /// `lock`'s row; `when` writes an RFC3339 time as how long ago it was, "—" for none.
    pub(crate) fn of(lock: Lock, when: impl Fn(&str) -> String) -> HeldRow {
        HeldRow {
            initials: initials(&lock.owner_handle),
            when: lock.locked_at.as_deref().map(&when).unwrap_or_else(|| "—".to_string()),
            stale: lock.stale,
            path: lock.path,
            handle: lock.owner_handle,
        }
    }
}

pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

#[cfg(test)]
#[path = "lock_rows_tests.rs"]
mod tests;
