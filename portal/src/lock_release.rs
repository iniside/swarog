//! Releasing a lock from the lock lists: `POST /r/{id}/locks/release` sends loreserver's `Unlock` on the session's
//! token for the repository, then goes back to the list it came from, with the reason in the query when loreserver
//! refused or could not be reached. The lists keep their `lore.locks` rows to the locks `Query` answers ([`Current`]),
//! since the bridge's copy lags a release until it reconciles.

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
use crate::session::Session;
use crate::Portal;

/// The query key a list page reads a release that did not happen from.
pub(crate) const RELEASE: &str = "release";

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct ReleaseForm {
    csrf: Option<String>,
    /// The branch's name.
    branch: String,
    path: String,
    /// The list page the form was on.
    back: String,
}

/// Whether `back` is the my locks page or the locks page `list` of the repository, with any query.
fn is_list(back: &str, list: &str) -> bool {
    [list, "/locks"].iter().any(|page| back == *page || back.strip_prefix(page).is_some_and(|rest| rest.starts_with('?')))
}

/// `back` with the reason `why` a release did not happen.
fn with_reason(back: &str, why: &str) -> String {
    let separator = if back.contains('?') { '&' } else { '?' };
    format!("{back}{separator}{RELEASE}={why}")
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

/// Releases the lock the form names and goes back to its list.
pub(crate) async fn release(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<ReleaseForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("a lock release refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(repository) = RepositoryId::parse(&id) else {
        return failed(&portal, Some(&session), &BrowseError::NotFound).await;
    };
    let list = format!("/r/{}/locks", repository.hex());
    let back = if is_list(&form.back, &list) { form.back.as_str() } else { list.as_str() };
    let released = async {
        if lock_path(&form.path).is_empty() {
            return Err("failed");
        }
        let repo = Repo::open(&portal, Some(&session), repository, Instant::now()).await.map_err(|error| reason(&error))?;
        let branch = repo.branch_id(&form.branch).await.map_err(|error| match error {
            BrowseError::NotFound => "gone",
            error => reason(&error),
        })?;
        repo.release(branch, &form.path).await.map_err(|error| reason(&error))?;
        Ok(())
    };
    match released.await {
        Ok(()) => Redirect::to(back).into_response(),
        Err(why) => {
            tracing::warn!("the lock of {:?} on {:?} in repository {} was not released: {why}", form.path, form.branch, repository.hex());
            Redirect::to(&with_reason(back, why)).into_response()
        }
    }
}

/// The banner of a release that did not happen, from the list's `release` query value.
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

/// The locks loreserver holds in one repository now (`Query`), which a list keeps its `lore.locks` rows to.
pub(crate) struct Current {
    pub(crate) locks: Vec<Held>,
    /// Branch ids by name, for the branches the page read.
    ids: HashMap<String, Bytes>,
}

impl Current {
    /// The locks `query` answers within [`COUNT_BUDGET`]; none when it fails or runs late, and the list keeps its rows.
    pub(crate) async fn read(query: impl Future<Output = Result<Vec<Held>, BrowseError>>, ids: HashMap<String, Bytes>) -> Option<Current> {
        match tokio::time::timeout(COUNT_BUDGET, query).await {
            Ok(Ok(locks)) => Some(Current { locks, ids }),
            Ok(Err(error)) => {
                tracing::warn!("the locks loreserver holds could not be read: {error}");
                None
            }
            Err(_) => {
                tracing::warn!("the locks loreserver holds were not read within {COUNT_BUDGET:?}");
                None
            }
        }
    }

    /// Whether loreserver still holds `lock`: a lock of its holder on its path, on its branch when the branch's id is
    /// known, else on any branch.
    pub(crate) fn holds(&self, lock: &Lock) -> bool {
        let path = lock_path(&lock.path);
        let branch = self.ids.get(&lock.branch);
        self.locks.iter().any(|held| {
            held.resource.as_ref().is_some_and(|resource| {
                owned_by(&held.owner, &lock.owner_id)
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
    let reads = repositories.into_iter().filter_map(|hex| RepositoryId::parse(hex).map(|id| (hex, id))).map(|(hex, id)| async move {
        let query = async {
            let repo = Repo::open(portal, Some(session), id, Instant::now()).await?;
            repo.query_repo().await
        };
        Current::read(query, HashMap::new()).await.map(|current| (hex.to_string(), current))
    });
    futures::future::join_all(reads).await.into_iter().flatten().collect()
}
