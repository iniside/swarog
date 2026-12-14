//! Home `/`, a signed-in user's start page from the portal mockup (`UILayout/portal/index.html`): the open merge
//! requests they are asked to review, their own open merge requests and the locks they hold, across the repositories
//! they read. A visitor with no session goes to the repositories list. A panel whose read fails says so; it never
//! fails the page.

use std::sync::Arc;

use axum::extract::State;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Router};
use serde::Serialize;

use crate::branch_names::{ends_of, name_in, names_by_repository};
use crate::browse_pages::{now_ms, page, signed_in};
use crate::gateway::review::{ListFilter, MergeRequestPage};
use crate::gateway::{Lock, LockPage};
use crate::pages::{ago, rfc3339_ms};
use crate::read_budget;
use crate::repository_names::{lock_repository, readable};
use crate::review_pages::{row, Row};
use crate::session::Session;
use crate::views::User;
use crate::Portal;

/// Rows of each panel.
const ROWS: u32 = 10;

/// `GET /`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/", get(home))
}

/// A merge request panel: one `review.list` page.
#[derive(Serialize)]
struct Panel {
    /// The open merge requests the filter keeps, past the rows shown too.
    open: i64,
    rows: Vec<Row>,
}

/// A lock the user holds.
#[derive(Serialize)]
struct HeldLock {
    path: String,
    /// The repository's name, else "unknown repository".
    repository: String,
    /// How long it has been held ("7 h"); empty when lorehub sent no time.
    held: String,
    stale: bool,
}

#[derive(Serialize)]
struct Locks {
    /// "3", or "10+" when lorehub holds more than the page shown.
    held: String,
    rows: Vec<HeldLock>,
}

#[derive(Serialize)]
struct HomePage {
    title: &'static str,
    user: Option<User>,
    nav: &'static str,
    /// "6 repositories" of the one `lorehub.list` page read; none when it failed.
    readable: Option<String>,
    review: Option<Panel>,
    mine: Option<Panel>,
    locks: Option<Locks>,
}

/// How long `lock` has been held at `now` ("7 h"), "under a minute" below one; empty with no time.
fn held(lock: &Lock, now: u64) -> String {
    let Some(at) = lock.locked_at.as_deref().and_then(rfc3339_ms) else {
        return String::new();
    };
    let ago = ago(at, now);
    ago.strip_suffix(" ago").map_or_else(|| "under a minute".to_string(), str::to_string)
}

fn locks(page: LockPage, now: u64) -> Locks {
    let count = page.locks.len();
    let held_count = if page.next.is_empty() { count.to_string() } else { format!("{count}+") };
    let rows = page
        .locks
        .into_iter()
        .map(|lock| HeldLock {
            held: held(&lock, now),
            repository: lock_repository(&lock),
            path: lock.path,
            stale: lock.stale,
        })
        .collect();
    Locks { held: held_count, rows }
}

async fn home(State(portal): State<Arc<Portal>>, Extension(session): Extension<Option<Arc<Session>>>) -> Response {
    let Some(session) = session else {
        return Redirect::to("/repositories").into_response();
    };
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let me = session.user_id.as_str();
    let asked = ListFilter { state: "open", reviewer_id: me, ..ListFilter::default() };
    let mine = ListFilter { state: "open", author_id: me, ..ListFilter::default() };
    let (asked, mine, held, names, user) = tokio::join!(
        review.list(&asked, "", ROWS),
        review.list(&mine, "", ROWS),
        portal.gateway.my_locks(&token, "", ROWS),
        portal.gateway.repository_names(&token),
        signed_in(&portal, Some(&session)),
    );
    let read = |what: &str, listed: Result<MergeRequestPage, _>| match listed {
        Ok(listed) => Some(listed),
        Err(error) => {
            read_budget::failed(&format!("the {what} panel of {}'s home", session.user_id), &error);
            None
        }
    };
    let (asked, mine) = (read("review requested", asked), read("open merge requests", mine));
    let (mut names, readable) = readable(names, &format!("{}'s home", session.user_id));
    let listed = || asked.iter().chain(mine.iter()).flat_map(|listed| &listed.items);
    let named = names.complete(&portal, &session, listed().map(|mr| mr.repository.as_str()));
    let ((), branches) = tokio::join!(named, names_by_repository(&portal, &session, ends_of(listed())));
    let branch = |repository: &str, id: &str| name_in(branches.get(repository).map(|named| &named.names), id);
    let now = now_ms();
    let panel = |listed: MergeRequestPage| Panel {
        open: listed.counts.open,
        rows: listed.items.iter().map(|mr| row(mr, Some(names.name_of(&mr.repository)), &branch, now)).collect(),
    };
    let locks = match held {
        Ok(held) => Some(locks(held, now)),
        Err(error) => {
            read_budget::failed(&format!("the locks of {}'s home", session.user_id), &error);
            None
        }
    };
    let model = HomePage { title: "Home", user, nav: "home", readable, review: asked.map(panel), mine: mine.map(panel), locks };
    page(&portal, "home.html", &model)
}

#[cfg(test)]
#[path = "home_pages_tests.rs"]
mod tests;
