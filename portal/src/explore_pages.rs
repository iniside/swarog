//! Explore, `/explore` (D9 to D11): the public repositories matching `q` and `topic`, one `lorehub.publicSearch` page
//! per view, for anyone. A signed-in user's query also shows up to [`OWN_ROWS`] private matches of
//! their own, from the list the Repositories page reads ([`browse::repositories`]). A visitor's page makes no other call, so it can name no private repository.

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{now_ms, page, signed_in, COUNT_BUDGET};
use crate::gateway::{OpError, LIST_PAGE};
use crate::lore::{browse, ListedRepository};
use crate::merge_request_pages::query_value;
use crate::pages::{self, ago, rfc3339_ms, Failure};
use crate::read_budget;
use crate::reasons::{MALFORMED_CURSOR, MALFORMED_QUERY, MALFORMED_TOPIC};
use crate::request_id;
use crate::session::Session;
use crate::views::User;
use crate::Portal;

/// The most matches of the caller's own repositories the page shows.
const OWN_ROWS: usize = 5;

/// `GET /explore`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/explore", get(explore))
}

/// Where a visitor who asks for Home or Repositories goes (D10): Explore, keeping the query `q`.
pub(crate) fn visitor_redirect(q: Option<&str>) -> Response {
    Redirect::to(&explore_href(q.unwrap_or_default(), "", "")).into_response()
}

/// The Explore URL of the query, topic and cursor; an empty one is left out.
fn explore_href(q: &str, topic: &str, cursor: &str) -> String {
    let pairs: Vec<String> = [("q", q), ("topic", topic), ("cursor", cursor)]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| format!("{name}={}", query_value(value)))
        .collect();
    match pairs.is_empty() {
        true => "/explore".to_string(),
        false => format!("/explore?{}", pairs.join("&")),
    }
}

#[derive(Default, Deserialize)]
struct Params {
    q: Option<String>,
    topic: Option<String>,
    cursor: Option<String>,
}

#[derive(Serialize)]
struct ExplorePage {
    title: &'static str,
    nav: &'static str,
    user: Option<User>,
    /// What the header's search box holds.
    header_query: String,
    query: String,
    topic: String,
    /// The caller's own matches; none draws no panel.
    own: Option<Own>,
    rows: Vec<Row>,
    /// The search gave no answer; `rows` is then empty and means nothing.
    refused: Option<Refused>,
    next: Option<String>,
}

#[derive(Serialize)]
struct Row {
    name: String,
    href: String,
    description: String,
    topics: Vec<Topic>,
    /// "Private" on a row of the caller's when the public list was read and does not hold it, else empty.
    visibility: &'static str,
    stars: u32,
    /// "6 min ago"; none when lorehub heard no push there.
    pushed: Option<String>,
}

#[derive(Serialize)]
struct Topic {
    name: String,
    href: String,
}

#[derive(Serialize)]
struct Own {
    rows: Vec<Row>,
    /// The list could not be read.
    failed: bool,
    /// The list was cut, so matches may be missing.
    more: bool,
    /// The Repositories page filtered by the query.
    all: String,
}

/// Why the panel holds no results.
#[derive(Serialize)]
struct Refused {
    heading: &'static str,
    detail: &'static str,
    failure: Option<Failure>,
    /// The page that asks again, or the first page when the cursor is what was refused.
    link: Option<(&'static str, String)>,
}

impl Refused {
    /// The panel's state for `error` and the status the page answers.
    fn of(error: &OpError, q: &str, topic: &str, cursor: &str) -> (StatusCode, Refused) {
        let invalid = |detail, link| {
            let refused = Refused {
                heading: "This search cannot be run",
                detail,
                failure: None,
                link,
            };
            (StatusCode::BAD_REQUEST, refused)
        };
        match error {
            OpError::Invalid(reason) if reason == MALFORMED_QUERY => invalid(
                "The search text is over 256 bytes or holds a character it cannot.",
                None,
            ),
            OpError::Invalid(reason) if reason == MALFORMED_TOPIC => invalid(
                "A topic is 1 to 32 letters a to z, digits and '-', not starting or ending with '-'.",
                None,
            ),
            OpError::Invalid(reason) if reason == MALFORMED_CURSOR => invalid(
                "This page of results does not exist.",
                Some(("First page", explore_href(q, topic, ""))),
            ),
            _ => {
                tracing::warn!("the public search failed: {error}");
                let status = match error {
                    OpError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                let refused = Refused {
                    heading: "Explore is unavailable",
                    detail: "Try again in a moment.",
                    failure: Some(Failure {
                        status: status.as_u16(),
                        request_id: request_id::current().map(|tag| format!("req:{}", tag.id)),
                    }),
                    link: Some(("Retry", explore_href(q, topic, cursor))),
                };
                (status, refused)
            }
        }
    }
}

fn row(repository: &ListedRepository, visibility: &'static str, now: u64) -> Row {
    Row {
        name: repository.name.clone(),
        href: format!("/r/{}", repository.id.hex()),
        description: repository.description.clone().unwrap_or_default(),
        topics: repository
            .topics
            .iter()
            .map(|topic| Topic {
                name: topic.clone(),
                href: explore_href("", topic, ""),
            })
            .collect(),
        visibility,
        stars: repository.stars,
        pushed: repository
            .last_push_at
            .as_deref()
            .and_then(rfc3339_ms)
            .map(|at| ago(at, now)),
    }
}

async fn explore(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    params: Result<Query<Params>, QueryRejection>,
) -> Response {
    // A query that does not parse (a repeated `q`, say) filters nothing.
    let params = params.map(|Query(params)| params).unwrap_or_default();
    let q = params.q.unwrap_or_default().trim().to_string();
    let topic = params.topic.unwrap_or_default().trim().to_string();
    let cursor = params.cursor.unwrap_or_default();
    let session = session.as_deref();

    // D9: own matches go with a query, on the first page only.
    let mine = async {
        let session = session.filter(|_| !q.is_empty() && cursor.is_empty())?;
        let read = browse::repositories(&portal, Some(session));
        Some(read_budget::within(COUNT_BUDGET, "the caller's repositories", read).await)
    };
    let (found, mine, user) = tokio::join!(
        portal.gateway.public_search(&q, &topic, &cursor, LIST_PAGE),
        mine,
        signed_in(&portal, session)
    );

    let now = now_ms();
    let (status, public, next, refused) = match found {
        Ok((public, next)) => (StatusCode::OK, public, next, None),
        Err(error) => {
            let (status, refused) = Refused::of(&error, &q, &topic, &cursor);
            (status, Vec::new(), String::new(), Some(refused))
        }
    };
    // A refused search is no search: its matches would answer something else than what was typed.
    let own = mine.filter(|_| status != StatusCode::BAD_REQUEST).and_then(|read| {
        let all = format!("/repositories?q={}", query_value(&q));
        let Some(listed) = read else {
            return Some(Own {
                rows: Vec::new(),
                failed: true,
                more: false,
                all,
            });
        };
        // The Repositories page's filter and its knowledge of what is public, plus the topic filter. A public one is
        // the public results' to show, on whatever page of them.
        let wanted = topic.to_lowercase();
        let mut kept: Vec<&ListedRepository> = pages::matching(&listed.listing, &q)
            .into_iter()
            .filter(|r| !r.public && public.iter().all(|p| p.id != r.id))
            .filter(|r| wanted.is_empty() || r.topics.contains(&wanted))
            .collect();
        let pushed = |r: &ListedRepository| r.last_push_at.as_deref().and_then(rfc3339_ms);
        kept.sort_by(|a, b| pushed(b).cmp(&pushed(a)).then_with(|| a.name.cmp(&b.name)));
        let visibility = if listed.visibility_known { "Private" } else { "" };
        let rows: Vec<Row> = kept
            .into_iter()
            .take(OWN_ROWS)
            .map(|r| row(r, visibility, now))
            .collect();
        let more = listed.listing.cut;
        (!rows.is_empty() || more).then_some(Own {
            rows,
            failed: false,
            more,
            all,
        })
    });
    let model = ExplorePage {
        title: "Explore",
        nav: "explore",
        user,
        header_query: q.clone(),
        next: (!next.is_empty()).then(|| explore_href(&q, &topic, &next)),
        rows: public.iter().map(|r| row(r, "", now)).collect(),
        query: q,
        topic,
        own,
        refused,
    };
    let mut response = page(&portal, "explore.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

#[cfg(test)]
#[path = "explore_pages_tests.rs"]
mod tests;
