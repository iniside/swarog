//! Locking and releasing from the pages: `POST /r/{id}/locks/release` (the lock lists, a file's lockbox) sends
//! loreserver's `Unlock` and `POST /r/{id}/locks/lock` (a file's lockbox) its `Lock`, on the session's token for the
//! repository, then go back to the page they came from, with the reason in the query when loreserver refused or could
//! not be reached. The pages read the locks `Query` answers ([`Current`]), since the bridge's `lorehub.locks` copy lags a
//! lock or a release until it reconciles.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use lore_wire::urc::lock::Lock as Held;
use serde::Deserialize;
use tonic::codegen::Bytes;

use crate::browse_pages::{failed, COUNT_BUDGET};
use crate::gateway::{owned_by, Lock};
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::locks::lock_path;
use crate::lore::RepositoryId;
use crate::manage_pages::{csrf_ok, Banner};
use crate::read_budget;
use crate::session::Session;
use crate::Portal;

/// The query key a page reads a release that did not happen from.
pub(crate) const RELEASE: &str = "release";
/// The query key a file page reads a lock that was not taken from.
pub(crate) const LOCK: &str = "lock";

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct LockForm {
    csrf: Option<String>,
    /// The branch's name.
    branch: String,
    path: String,
    /// The page the form was on.
    back: String,
}

/// Whether `back` is a page a form may go back to: the my locks page, the locks page of the repository at `base`
/// (`/r/<hex>`), with any query, or one of its file pages; printable ASCII alone, as a `Location` carries it.
fn is_back(back: &str, base: &str) -> bool {
    let list = format!("{base}/locks");
    let on_list = [list.as_str(), "/locks"]
        .iter()
        .any(|page| back == *page || back.strip_prefix(page).is_some_and(|rest| rest.starts_with('?')));
    let on_file = back.strip_prefix(base).is_some_and(|rest| rest.starts_with("/blob/"));
    (on_list || on_file) && back.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Whether `path` is one a form may lock or release: a repository path past its leading `/`, with no empty, `.` or
/// `..` segment, no backslash and no control character (a NUL among them); anything else is refused before Lore.
fn is_lockable(path: &str) -> bool {
    let path = lock_path(path);
    !path.is_empty()
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
        && !path.chars().any(|c| c == '\\' || c.is_control())
}

/// `back` with the reason `why` the action under the query key `key` did not happen.
fn with_reason(back: &str, key: &str, why: &str) -> String {
    let separator = if back.contains('?') { '&' } else { '?' };
    format!("{back}{separator}{key}={why}")
}

/// What a form asks loreserver for.
#[derive(Clone, Copy)]
enum Act {
    Lock,
    Release,
}

/// The reason a failed call is shown by. A refusal (no write, another user's lock without owner or admin) reaches the
/// portal as NotFound, as `LoreError` reads `PermissionDenied`, so NotFound is `refused`.
fn reason(error: &BrowseError) -> &'static str {
    match error {
        BrowseError::NotFound => "refused",
        BrowseError::Unavailable(_) => "unavailable",
        BrowseError::Failed(_) | BrowseError::PastCut => "failed",
    }
}

/// Releases the lock the form names and goes back to its page.
pub(crate) async fn release(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<LockForm>,
) -> Response {
    act(Act::Release, &portal, &session, &id, form).await
}

/// Takes the lock of the file the form names and goes back to its page.
pub(crate) async fn lock(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<LockForm>,
) -> Response {
    act(Act::Lock, &portal, &session, &id, form).await
}

/// Sends `act` of the form's lock to loreserver and goes back to the form's page, the repository's locks page when
/// that is not one [`is_back`] allows.
async fn act(act: Act, portal: &Portal, session: &Session, id: &str, form: LockForm) -> Response {
    let (key, verb) = match act {
        Act::Lock => (LOCK, "lock"),
        Act::Release => (RELEASE, "release"),
    };
    if !csrf_ok(session, form.csrf.as_deref()) {
        tracing::warn!("a lock {verb} refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(repository) = RepositoryId::parse(id) else {
        return failed(portal, Some(session), &BrowseError::NotFound).await;
    };
    let base = format!("/r/{}", repository.hex());
    let list = format!("{base}/locks");
    let back = if is_back(&form.back, &base) {
        form.back.as_str()
    } else {
        list.as_str()
    };
    let done = async {
        if !is_lockable(&form.path) {
            return Err("failed");
        }
        let repo = Repo::open(portal, Some(session), repository, Instant::now())
            .await
            .map_err(|error| reason(&error))?;
        let branch = repo.branch_id(&form.branch).await.map_err(|error| match error {
            BrowseError::NotFound => "gone",
            error => reason(&error),
        })?;
        let sent = match act {
            Act::Lock => repo.lock(branch, &form.path).await.map(drop),
            Act::Release => repo.release(branch, &form.path).await.map(drop),
        };
        sent.map_err(|error| reason(&error))
    };
    match done.await {
        Ok(()) => Redirect::to(back).into_response(),
        Err(why) => {
            tracing::warn!(
                "the {verb} of {:?} on {:?} in repository {} did not happen: {why}",
                form.path,
                form.branch,
                repository.hex()
            );
            Redirect::to(&with_reason(back, key, why)).into_response()
        }
    }
}

/// The banner of a release that did not happen, from the page's `release` query value.
pub(crate) fn banner(why: Option<&str>) -> Option<Banner> {
    let text = match why? {
        "refused" => "Lore refused to release the lock. Releasing needs write access, and another user's lock needs an owner or admin of the repository.",
        "gone" => "The lock was not released: its branch no longer exists.",
        "unavailable" => "The lock could not be released right now. Try again later.",
        "failed" => "The lock could not be released.",
        _ => return None,
    };
    Some(Banner::err(text))
}

/// The banner of a lock that was not taken, from the file page's `lock` query value.
pub(crate) fn lock_banner(why: Option<&str>) -> Option<Banner> {
    let text = match why? {
        "refused" => "Lore refused to lock the file. Locking needs write access to the repository.",
        "gone" => "The file was not locked: its branch no longer exists.",
        "unavailable" => "The file could not be locked right now. Try again later.",
        "failed" => "The file could not be locked.",
        _ => return None,
    };
    Some(Banner::err(text))
}

/// The locks loreserver holds now (`Query`), which a list keeps its `lorehub.locks` rows to and a file page shows.
pub(crate) struct Current {
    pub(crate) locks: Vec<Held>,
    /// Branch ids by name, for the branches the page read.
    ids: HashMap<String, Bytes>,
}

impl Current {
    /// The locks `query` answers within [`COUNT_BUDGET`]; none when it fails or runs late, and the list keeps its rows
    /// (a file page walks `lorehub.locks`), which may lag loreserver, so the page is marked partial
    /// ([`read_budget::within`]).
    pub(crate) async fn read(
        query: impl Future<Output = Result<Vec<Held>, BrowseError>>,
        ids: HashMap<String, Bytes>,
    ) -> Option<Current> {
        let locks = read_budget::within(COUNT_BUDGET, "the locks loreserver holds", query).await?;
        Some(Current { locks, ids })
    }

    /// Whether loreserver still holds `lock`: a lock of its holder on its path, on its branch when the branch's id is
    /// known, else on any branch. A lock with no owner id (`lorehub.publicLocks` clears it) matches on path and branch
    /// alone: a Lore lock is exclusive per path on a branch.
    pub(crate) fn holds(&self, lock: &Lock) -> bool {
        let path = lock_path(&lock.path);
        let branch = self.ids.get(&lock.branch);
        self.locks.iter().any(|held| {
            held.resource.as_ref().is_some_and(|resource| {
                (lock.owner_id.is_empty() || owned_by(&held.owner, &lock.owner_id))
                    && lock_path(&resource.description) == path
                    && branch.is_none_or(|id| *id == resource.branch)
            })
        })
    }
}

/// [`Current`] of each repository (hex) `locks` are in, opened on `session`'s token, all at once; a repository that
/// could not be opened or read within [`COUNT_BUDGET`] is left out.
pub(crate) async fn current_of(portal: &Portal, session: &Session, locks: &[Lock]) -> HashMap<String, Current> {
    let mut repositories: Vec<&str> = locks.iter().map(|lock| lock.repository.as_str()).collect();
    repositories.sort_unstable();
    repositories.dedup();
    let reads = repositories
        .into_iter()
        .filter_map(|hex| RepositoryId::parse(hex).map(|id| (hex, id)))
        .map(|(hex, id)| async move {
            let query = async {
                let repo = Repo::open(portal, Some(session), id, Instant::now()).await?;
                repo.query_repo().await
            };
            Current::read(query, HashMap::new())
                .await
                .map(|current| (hex.to_string(), current))
        });
    futures::future::join_all(reads).await.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(owner_id: &str) -> Lock {
        serde_json::from_value(serde_json::json!({
            "repository": "r", "branch": "main", "path": "hero.psd", "owner_id": owner_id, "owner_handle": "marta.k",
            "locked_at": null, "stale": false,
        }))
        .unwrap()
    }

    fn current(owner: &str) -> Current {
        let resource = crate::lore::locks::resource(Bytes::from_static(b"main-id"), "hero.psd");
        let held = Held {
            resource: Some(resource),
            owner: owner.to_string(),
            locked_at: None,
        };
        Current {
            locks: vec![held],
            ids: HashMap::from([("main".to_string(), Bytes::from_static(b"main-id"))]),
        }
    }

    #[test]
    fn a_lock_with_no_owner_id_is_held_on_its_path_and_branch_whoever_holds_it() {
        assert!(current("user-9").holds(&lock("")));
        let mut other = lock("");
        other.path = "other.psd".to_string();
        assert!(!current("user-9").holds(&other));
        let mut elsewhere = lock("");
        elsewhere.branch = "main".to_string();
        let mut moved = current("user-9");
        moved.ids.insert("main".to_string(), Bytes::from_static(b"other-id"));
        assert!(!moved.holds(&elsewhere));
    }

    #[test]
    fn a_lock_with_an_owner_id_is_held_only_by_that_owner() {
        assert!(current("user-9").holds(&lock("user-9")));
        assert!(!current("user-9").holds(&lock("user-8")));
    }
}
