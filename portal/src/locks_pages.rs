//! The repository locks page `/r/{id}/locks`, behind a signed-in session: one `lore.locks` page over every branch,
//! oldest first, filtered to all, the user's own or the stale locks of that page. A read that fails, other than a
//! repository the user may not read, leaves the page saying the locks are unknown, never that there are none.

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, open_counting, page, user};
use crate::gateway::{is_mine, Lock, OpError};
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::pages::{ago, rfc3339_ms, RepoView};
use crate::session::Session;
use crate::views::{initials, User};
use crate::Portal;

/// The filters, in the order drawn.
const FILTERS: [(&str, &str); 3] = [("all", "All"), ("mine", "Mine"), ("stale", "Stale only")];

/// `GET /r/{id}/locks`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/locks", get(locks))
}

#[derive(Deserialize)]
struct Params {
    filter: Option<String>,
    cursor: Option<String>,
}

/// The filter's key (an unknown or missing one is `all`) and the cursor (empty: the first page).
fn asked(params: Result<Query<Params>, QueryRejection>) -> (&'static str, String) {
    let Ok(Query(params)) = params else {
        return ("all", String::new());
    };
    let filter = FILTERS.iter().map(|(key, _)| *key).find(|key| params.filter.as_deref() == Some(key)).unwrap_or("all");
    (filter, params.cursor.unwrap_or_default())
}

#[derive(Serialize)]
struct FilterTab {
    label: &'static str,
    href: String,
    on: bool,
}

#[derive(Serialize)]
struct Row {
    path: String,
    /// The holder's handle, else the owner id lore sent.
    owner: String,
    initials: String,
    mine: bool,
    branch: String,
    /// "3 d ago"; empty when lore sent no time.
    since: String,
    stale: bool,
}

#[derive(Serialize)]
struct LocksPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    tab: &'static str,
    filter: &'static str,
    filters: Vec<FilterTab>,
    /// The rows the filter keeps of the page read; none when the locks could not be read.
    rows: Option<Vec<Row>>,
    /// The locks of the page read, before the filter.
    read: usize,
    /// The first page, when this is a later one.
    first: Option<String>,
    /// The page after this one, when lore holds more.
    next: Option<String>,
}

/// The locks page at `base` with `filter`, from `cursor` (empty: the first page).
fn href(base: &str, filter: &str, cursor: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("filter", filter);
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
    }
    format!("{base}?{}", query.finish())
}

/// The row of `lock` for the player `player_id` at `now` (Unix milliseconds).
fn row(lock: Lock, player_id: &str, now: u64) -> Row {
    let mine = is_mine(&lock, player_id);
    let owner = if lock.owner_handle.is_empty() { lock.owner_id.clone() } else { lock.owner_handle };
    let since = lock.locked_at.as_deref().and_then(rfc3339_ms).map(|at| ago(at, now)).unwrap_or_default();
    Row {
        initials: initials(&owner),
        mine,
        owner,
        path: lock.path,
        branch: lock.branch,
        since,
        stale: lock.stale,
    }
}

async fn locks(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    params: Result<Query<Params>, QueryRejection>,
) -> Response {
    let (filter, cursor) = asked(params);
    let built = async {
        let opened = open_counting(&portal, Some(&session), &id, true).await?;
        let repository = RepositoryId::parse(&id).ok_or(BrowseError::NotFound)?;
        let token = opened.bearer(Some(session.as_ref())).await;
        // An empty branch reads the locks of every branch.
        let listed = match portal.gateway.locks(token.as_deref(), &repository, "", &cursor).await {
            Ok(page) => Some(page),
            Err(OpError::NotFound) => return Err(BrowseError::NotFound),
            Err(error) => {
                tracing::warn!("the locks of repository {} could not be read: {error}", repository.hex());
                None
            }
        };
        let repo = opened.view(&portal);
        let base = format!("{}/locks", repo.href);
        let filters = FILTERS.iter().map(|(key, label)| FilterTab { label, href: href(&base, key, ""), on: *key == filter }).collect();
        let first = (!cursor.is_empty()).then(|| href(&base, filter, ""));
        let (rows, read, next) = match listed {
            Some(listed) => {
                let read = listed.locks.len();
                let next = (!listed.next.is_empty()).then(|| href(&base, filter, &listed.next));
                let now = now_ms();
                let rows = listed
                    .locks
                    .into_iter()
                    .map(|lock| row(lock, &session.player_id, now))
                    .filter(|row| match filter {
                        "mine" => row.mine,
                        "stale" => row.stale,
                        _ => true,
                    })
                    .collect();
                (Some(rows), read, next)
            }
            None => (None, 0, None),
        };
        Ok::<_, BrowseError>(LocksPage {
            title: format!("{} locks", repo.name),
            user: user(Some(&session)),
            repo,
            tab: "locks",
            filter,
            filters,
            rows,
            read,
            first,
            next,
        })
    }
    .await;
    match built {
        Ok(model) => page(&portal, "repo-locks.html", &model),
        Err(error) => failed(&portal, Some(&session), &error),
    }
}

#[cfg(test)]
#[path = "locks_pages_tests.rs"]
mod tests;
