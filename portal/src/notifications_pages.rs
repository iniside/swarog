//! The notifications page, `GET /notifications?tab=unread|all&cursor=`: one `notifications.list` page of the
//! signed-in user's inbox, newest first, with the repository names of one `lore.list` page read beside it. Its two forms,
//! `POST /notifications/{id}/read` (Mark as read) and `POST /notifications/read` (Mark all as read up to the page's
//! newest), check the session's CSRF token before any call, send their op once and answer 303 back to the page's
//! tab; a refusal is the page again with the refusal as a banner. A failed list read is the inbox-unknown state, never
//! an empty inbox. The unread count is the inbox's whole unread count, so only the Unread tab carries it.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, page, user};
use crate::gateway::inbox::{InboxFilter, Notification};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::{query_value, token};
use crate::pages::{ago, rfc3339_ms};
use crate::review_pages::segment;
use crate::session::Session;
use crate::views::User;
use crate::Portal;

/// The most notifications one page shows.
const PAGE: i64 = 25;

/// The tabs, in the order drawn.
const TABS: [(&str, &str); 2] = [("unread", "Unread"), ("all", "All")];

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/notifications", get(notifications))
        .route("/notifications/read", post(mark_all_read))
        .route("/notifications/{id}/read", post(mark_read))
}

#[derive(Deserialize)]
struct Params {
    tab: Option<String>,
    cursor: Option<String>,
}

/// The tab's key: an unknown or missing one is `unread`.
fn tab_of(asked: Option<&str>) -> &'static str {
    TABS.iter().map(|(key, _)| *key).find(|key| asked == Some(key)).unwrap_or("unread")
}

/// The page of `tab` from `cursor` (empty: the first page).
fn href(tab: &str, cursor: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("tab", tab);
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
    }
    format!("/notifications?{}", query.finish())
}

#[derive(Serialize)]
struct Tab {
    label: &'static str,
    href: String,
    on: bool,
    /// The inbox's unread count, on the Unread tab only.
    count: Option<i64>,
}

#[derive(Serialize)]
struct Row {
    /// The Mark as read form's action.
    read_href: String,
    unread: bool,
    /// The icon's tone: `info`, `accent`, `ok`, `warn` or empty.
    tone: &'static str,
    actor: String,
    /// What happened, after the actor; for a kind that is no review, the notification's title.
    verb: String,
    /// The merge request's id, for a review notification.
    merge_request: String,
    title: String,
    /// The merge request's page, plus the file's anchor when the notification names a file; empty for other kinds.
    href: String,
    body: String,
    /// The repository's name, else its id; empty when the kind names none.
    repository: String,
    repository_href: String,
    file: String,
    line: i64,
    /// "3 h ago"; empty when the module sent no time.
    when: String,
}

#[derive(Serialize)]
struct NotificationsPage {
    title: &'static str,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    tabs: Vec<Tab>,
    banner: Option<Banner>,
    /// None when the inbox could not be read.
    rows: Option<Vec<Row>>,
    /// The page's newest position, the `up_to` of Mark all as read; empty when the page holds none.
    newest: String,
    unread: i64,
    first: Option<String>,
    next: Option<String>,
}

/// The tone and verb of a review notification `kind`; none for any other kind.
fn review(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "review.requested" => ("info", "requested your review on"),
        "review.mentioned" => ("accent", "mentioned you in"),
        "review.commented" => ("", "commented on"),
        "review.approved" => ("ok", "approved"),
        "review.changes_requested" => ("warn", "requested changes on"),
        "review.merged" => ("ok", "merged"),
        "review.closed" => ("", "closed"),
        "review.reopened" => ("info", "reopened"),
        _ => return None,
    })
}

fn row(n: Notification, names: &HashMap<String, String>, now: u64) -> Row {
    let when = rfc3339_ms(&n.created_at).map(|at| ago(at, now)).unwrap_or_default();
    let (repository, repository_href) = if n.repository.is_empty() {
        (String::new(), String::new())
    } else {
        let name = names.get(&n.repository).cloned().unwrap_or_else(|| n.repository.clone());
        (name, format!("/r/{}", segment(&n.repository)))
    };
    let unread = n.read_at.is_empty();
    let read_href = format!("/notifications/{}/read", segment(&n.id));
    let Some((tone, verb)) = review(&n.kind).filter(|_| !n.repository.is_empty() && !n.subject.is_empty()) else {
        return Row {
            read_href,
            unread,
            tone: "",
            actor: n.actor_handle,
            verb: n.title,
            merge_request: String::new(),
            title: String::new(),
            href: String::new(),
            body: n.body,
            repository,
            repository_href,
            file: n.file,
            line: n.line,
            when,
        };
    };
    let mut href = format!("/r/{}/mr/{}", segment(&n.repository), segment(&n.subject));
    if !n.file.is_empty() {
        href = format!("{href}/files?file={}", query_value(&n.file));
    }
    Row {
        read_href,
        unread,
        tone,
        actor: n.actor_handle,
        verb: verb.to_string(),
        merge_request: n.subject,
        title: n.title,
        href,
        body: n.body,
        repository,
        repository_href,
        file: n.file,
        line: n.line,
        when,
    }
}

/// The page of `tab` from `cursor`, with `banner` over it, answered with `status`.
async fn render(portal: &Portal, session: &Session, tab: &'static str, cursor: &str, banner: Option<Banner>, status: StatusCode) -> Response {
    let token = token(session).await;
    let filter = InboxFilter { unread_only: tab == "unread", ..InboxFilter::default() };
    let inbox = portal.gateway.inbox(&token);
    let (listed, names) = tokio::join!(inbox.list(&filter, cursor, PAGE), portal.gateway.repository_names(&token));
    let names = names.map(|(names, _)| names).unwrap_or_else(|error| {
        tracing::warn!("the repository names of the notifications page could not be read: {error}");
        HashMap::new()
    });
    let first = (!cursor.is_empty()).then(|| href(tab, ""));
    let (rows, newest, unread, next) = match listed {
        Ok(listed) => {
            let now = now_ms();
            let next = (!listed.next_cursor.is_empty()).then(|| href(tab, &listed.next_cursor));
            let rows = listed.items.into_iter().map(|n| row(n, &names, now)).collect();
            (Some(rows), listed.newest, Some(listed.unread), next)
        }
        Err(error) => {
            tracing::warn!("the notifications of {} could not be read: {error}", session.player_id);
            (None, String::new(), None, None)
        }
    };
    let tabs = TABS
        .iter()
        .map(|(key, label)| Tab { label, href: href(key, ""), on: *key == tab, count: unread.filter(|_| *key == "unread") })
        .collect();
    let model = NotificationsPage {
        title: "Notifications",
        user: user(Some(session)),
        nav: "notifications",
        tab,
        tabs,
        banner,
        rows,
        newest,
        unread: unread.unwrap_or(0),
        first,
        next,
    };
    let mut response = page(portal, "notifications.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn notifications(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    params: Result<Query<Params>, QueryRejection>,
) -> Response {
    let (tab, cursor) = match params {
        Ok(Query(params)) => (tab_of(params.tab.as_deref()), params.cursor.unwrap_or_default()),
        Err(_) => ("unread", String::new()),
    };
    render(&portal, &session, tab, &cursor, None, StatusCode::OK).await
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct MarkForm {
    csrf: Option<String>,
    tab: String,
    /// The newest position of the page the form was on (Mark all as read only).
    up_to: String,
}

/// 303 back to `tab` when the op took `sent`; else the page with the refusal's banner, or the page of its own that an
/// error that is no refusal answers. The op is never sent again.
async fn answered(portal: &Portal, session: &Session, tab: &'static str, sent: Result<(), OpError>, doing: &str) -> Response {
    let error = match sent {
        Ok(()) => return Redirect::to(&href(tab, "")).into_response(),
        Err(error) => error,
    };
    let (status, banner) = match &error {
        OpError::NotFound => (StatusCode::NOT_FOUND, Banner::err("That notification is not in your inbox.")),
        OpError::Invalid(reason) => (StatusCode::BAD_REQUEST, Banner::err(format!("{doing} was refused: {reason}"))),
        OpError::Conflict(reason) => (StatusCode::CONFLICT, Banner::err(format!("{doing} was refused: {reason}"))),
        OpError::Forbidden(reason) => (StatusCode::FORBIDDEN, Banner::err(format!("{doing} was refused: {reason}"))),
        OpError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, Banner::err(format!("{doing} is unavailable right now. Try again later."))),
        OpError::Unauthorized | OpError::Failed(_) => return failed(portal, Some(session), &BrowseError::from(error)),
    };
    tracing::warn!("{doing} for {} refused: {error}", session.player_id);
    render(portal, session, tab, "", Some(banner), status).await
}

async fn mark_read(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<MarkForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("mark as read refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let tab = tab_of(Some(&form.tab));
    let token = token(&session).await;
    let sent = portal.gateway.inbox(&token).mark_read(&id).await;
    answered(&portal, &session, tab, sent, "Marking as read").await
}

async fn mark_all_read(State(portal): State<Arc<Portal>>, Extension(session): Extension<Arc<Session>>, Form(form): Form<MarkForm>) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("mark all as read refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let tab = tab_of(Some(&form.tab));
    let token = token(&session).await;
    let sent = portal.gateway.inbox(&token).mark_all_read(&form.up_to, &InboxFilter::default()).await;
    answered(&portal, &session, tab, sent, "Marking all as read").await
}

#[cfg(test)]
#[path = "notifications_pages_tests.rs"]
mod tests;
