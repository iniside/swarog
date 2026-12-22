//! The notifications page, `GET /notifications?tab=unread|all&cursor=`: one `notifications.list` page of the
//! signed-in user's inbox, newest first, with the repository names of one `lorehub.list` page read beside it. Its two forms,
//! `POST /notifications/{id}/read` (Mark as read) and `POST /notifications/read` (Mark all as read up to the page's
//! newest), check the session's CSRF token before any call, send their op once and answer 303 back to the page's
//! tab; a refusal is the page again with the refusal as a banner. A failed list read is the inbox-unknown state, never
//! an empty inbox. The unread count is the inbox's whole unread count, so only the Unread tab carries it.
//!
//! The Repository and Reason chips narrow the list (`repository=<id>&kind=<kind>`, the `InboxFilter`): each chip's
//! options are links that keep the tab and the other chip, a set chip is a link that clears only itself, and both
//! forms carry the filters, so Mark all as read stamps only the rows the page shows. Rows are grouped by day, each with
//! its kind's icon; a review request also offers Start review. [`bell`] builds the shell bell's list.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, page};
use crate::gateway::inbox::{InboxFilter, Notification};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::pages::{ago, rfc3339_ms};
use crate::pages_history::{day_label, days, Day};
use crate::repository_names::Names;
use crate::review_pages::segment;
use crate::session::Session;
use crate::shell;
use crate::views::{BellRow, User};
use crate::Portal;

/// The most notifications one page shows.
const PAGE: i64 = 25;

/// The tabs, in the order drawn.
const TABS: [(&str, &str); 2] = [("unread", "Unread"), ("all", "All")];

/// The Reason chip's options: the review and watch kinds a notification can have, with their labels, in the order drawn.
const REASONS: [(&str, &str); 10] = [
    ("review.requested", "Review requested"),
    ("review.mentioned", "Mentioned"),
    ("review.commented", "Commented"),
    ("review.approved", "Approved"),
    ("review.changes_requested", "Changes requested"),
    ("review.merged", "Merged"),
    ("review.closed", "Closed"),
    ("review.reopened", "Reopened"),
    (PUSHED, "Pushed"),
    (MERGE_REQUEST_OPENED, "New merge request"),
];

/// The kinds a watcher of a repository gets (`modules/notifications/src/watch.rs`). A push carries the branch name as
/// its title and the new head as its subject, a merge request its title, id and number; the actor is empty when
/// unknown.
const PUSHED: &str = "repository.pushed";
const MERGE_REQUEST_OPENED: &str = "repository.merge_request_opened";

/// How many characters of a pushed head the page shows.
const SHORT_HEAD: usize = 7;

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
    repository: Option<String>,
    kind: Option<String>,
}

/// What the page lists: the tab and the chips' filters (each empty one filters nothing).
#[derive(Clone, Copy)]
struct Scope<'a> {
    tab: &'static str,
    /// An opaque repository id.
    repository: &'a str,
    /// One of [`REASONS`].
    kind: &'a str,
}

impl<'a> Scope<'a> {
    /// The scope the query or a form asked for: an unknown tab is `unread`, an unknown kind filters nothing.
    fn of(tab: Option<&str>, repository: &'a str, kind: &'a str) -> Self {
        let kind = REASONS
            .iter()
            .map(|(key, _)| *key)
            .find(|key| *key == kind)
            .unwrap_or("");
        Scope {
            tab: tab_of(tab),
            repository: repository.trim(),
            kind,
        }
    }

    fn filter(&self) -> InboxFilter<'a> {
        InboxFilter {
            unread_only: self.tab == "unread",
            repository: self.repository,
            kind: self.kind,
        }
    }
}

/// The tab's key: an unknown or missing one is `unread`.
fn tab_of(asked: Option<&str>) -> &'static str {
    TABS.iter()
        .map(|(key, _)| *key)
        .find(|key| asked == Some(key))
        .unwrap_or("unread")
}

/// The page of `scope` from `cursor` (empty: the first page).
fn href(scope: Scope<'_>, cursor: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("tab", scope.tab);
    if !scope.repository.is_empty() {
        query.append_pair("repository", scope.repository);
    }
    if !scope.kind.is_empty() {
        query.append_pair("kind", scope.kind);
    }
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

/// One option of a filter chip: a link to the first page with it set.
#[derive(Serialize)]
struct ChipOption {
    label: String,
    href: String,
}

/// A filter chip: unset, a dashed chip that opens its options; set, the chosen name and a link that clears it.
#[derive(Serialize)]
struct Chip {
    label: &'static str,
    /// The chosen option's name; none while unset.
    value: Option<String>,
    /// The first page without this chip, the other kept.
    clear: String,
    options: Vec<ChipOption>,
    /// The empty options list's line.
    none: &'static str,
}

#[derive(Serialize)]
struct Link {
    label: String,
    href: String,
}

#[derive(Serialize)]
struct Row {
    /// The Mark as read form's action.
    read_href: String,
    unread: bool,
    /// The notification's kind, which picks its icon.
    kind: String,
    /// The icon's tone: `info`, `accent`, `ok`, `warn` or empty.
    tone: &'static str,
    actor: String,
    /// What happened, after the actor; for a kind that is no review, the notification's title.
    verb: String,
    /// The merge request's number, for a review notification.
    number: i64,
    title: String,
    /// The merge request's page, plus the file's anchor when the notification names a file; empty for other kinds.
    href: String,
    /// The branch a watched push went to; empty for other kinds.
    branch: String,
    /// The pushed head's revision page.
    revision: Option<Link>,
    /// The row came of watching the repository.
    watched: bool,
    /// Start review's link, the merge request's files: a review request only.
    review_href: String,
    body: String,
    /// The repository's name, else "unknown repository", never its id; empty when the kind names none.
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
    chips: Vec<Chip>,
    /// The filters the forms carry back.
    repository: String,
    kind: String,
    banner: Option<Banner>,
    /// None when the inbox could not be read.
    days: Option<Vec<Day<Row>>>,
    /// The page's newest position, the `up_to` of Mark all as read; empty when the page holds none.
    newest: String,
    /// The inbox's whole unread count, whatever the chips filter.
    unread: i64,
    /// A chip is set, so the list is a part of the inbox and the unread count no count of it.
    filtered: bool,
    /// The shown rows hold an unread one: Mark all as read has something to stamp.
    shows_unread: bool,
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

/// The tone and words of a watch notification `n`, which the portal makes of its parts; none for any other kind. With
/// no actor the words are the whole sentence's start.
fn watched(n: &Notification) -> Option<(&'static str, &'static str)> {
    let anonymous = n.actor_handle.is_empty();
    Some(match n.kind.as_str() {
        PUSHED if anonymous => ("", "New push to"),
        PUSHED => ("", "pushed to"),
        MERGE_REQUEST_OPENED if anonymous => ("info", "New merge request"),
        MERGE_REQUEST_OPENED => ("info", "opened"),
        _ => return None,
    })
}

/// The row of `n` and the label of its day.
fn row(n: Notification, names: &Names, now: u64) -> (String, Row) {
    let at = rfc3339_ms(&n.created_at);
    let day = at.map(|at| day_label(at, now)).unwrap_or_default();
    let when = at.map(|at| ago(at, now)).unwrap_or_default();
    let (repository, repository_href) = if n.repository.is_empty() {
        (String::new(), String::new())
    } else {
        let name = names.name_of(&n.repository);
        (name, format!("/r/{}", segment(&n.repository)))
    };
    let unread = n.read_at.is_empty();
    let read_href = format!("/notifications/{}/read", segment(&n.id));
    let linked = !n.repository.is_empty() && !n.subject.is_empty();
    if let Some((tone, verb)) = watched(&n) {
        let pushed = n.kind == PUSHED;
        let repository_page = format!("/r/{}", segment(&n.repository));
        let (href, revision) = match (linked, pushed) {
            (false, _) => (String::new(), None),
            (true, true) => {
                let link = Link {
                    label: format!("rev:{}", n.subject.chars().take(SHORT_HEAD).collect::<String>()),
                    href: format!("{repository_page}/rev/{}", segment(&n.subject)),
                };
                (String::new(), Some(link))
            }
            (true, false) => (format!("{repository_page}/mr/{}", segment(&n.subject)), None),
        };
        let (branch, title) = if pushed {
            (n.title, String::new())
        } else {
            (String::new(), n.title)
        };
        let row = Row {
            read_href,
            unread,
            kind: n.kind,
            tone,
            actor: n.actor_handle,
            verb: verb.to_string(),
            number: n.number,
            title,
            href,
            branch,
            revision,
            watched: true,
            review_href: String::new(),
            body: n.body,
            repository,
            repository_href,
            file: n.file,
            line: n.line,
            when,
        };
        return (day, row);
    }
    let Some((tone, verb)) = review(&n.kind).filter(|_| linked) else {
        return (
            day,
            Row {
                read_href,
                unread,
                kind: n.kind,
                tone: "",
                actor: n.actor_handle,
                verb: n.title,
                number: 0,
                title: String::new(),
                href: String::new(),
                branch: String::new(),
                revision: None,
                watched: false,
                review_href: String::new(),
                body: n.body,
                repository,
                repository_href,
                file: n.file,
                line: n.line,
                when,
            },
        );
    };
    let mr = format!("/r/{}/mr/{}", segment(&n.repository), segment(&n.subject));
    let href = if n.file.is_empty() {
        mr.clone()
    } else {
        format!("{mr}/files")
    };
    let review_href = if n.kind == "review.requested" {
        format!("{mr}/files")
    } else {
        String::new()
    };
    (
        day,
        Row {
            read_href,
            unread,
            kind: n.kind,
            tone,
            actor: n.actor_handle,
            verb: verb.to_string(),
            number: n.number,
            title: n.title,
            href,
            branch: String::new(),
            revision: None,
            watched: false,
            review_href,
            body: n.body,
            repository,
            repository_href,
            file: n.file,
            line: n.line,
            when,
        },
    )
}

/// The shell bell's line for `n`: its kind's icon and tone, the actor and what happened (a review's or a watched merge
/// request's `!number`, a watched push's branch, else the notification's title), a watched repository's name from
/// `names`, and when.
pub(crate) fn bell(n: Notification, names: &Names, now: u64) -> BellRow {
    let repository = watched_repository(&n).map(|id| names.name_of(id)).unwrap_or_default();
    let when = rfc3339_ms(&n.created_at).map(|at| ago(at, now)).unwrap_or_default();
    let worded = watched(&n).or_else(|| review(&n.kind).filter(|_| !n.repository.is_empty() && !n.subject.is_empty()));
    let (tone, verb, number) = match worded {
        Some((tone, verb)) if n.number > 0 => (tone, verb.to_string(), n.number),
        Some((tone, verb)) => (tone, format!("{verb} {}", n.title), 0),
        None => ("", n.title, 0),
    };
    BellRow {
        kind: n.kind,
        tone,
        actor: n.actor_handle,
        verb,
        number,
        repository,
        when,
    }
}

/// The repository of a watch notification `n`, whose bell line names it; none for any other kind.
pub(crate) fn watched_repository(n: &Notification) -> Option<&str> {
    watched(n).map(|_| n.repository.as_str()).filter(|id| !id.is_empty())
}

/// The Repository and Reason chips over `scope`; the repository options are the names one `lorehub.list` page read,
/// by name.
fn chips(scope: Scope<'_>, names: &HashMap<String, String>, names_read: bool) -> Vec<Chip> {
    let mut repositories: Vec<(&String, &String)> = names.iter().collect();
    repositories.sort_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(b.0)));
    let repository = Chip {
        label: "Repository",
        value: (!scope.repository.is_empty()).then(|| {
            names
                .get(scope.repository)
                .cloned()
                .unwrap_or_else(|| crate::repository_names::UNKNOWN_REPOSITORY.to_string())
        }),
        clear: href(
            Scope {
                repository: "",
                ..scope
            },
            "",
        ),
        options: repositories
            .into_iter()
            .map(|(id, name)| ChipOption {
                label: name.clone(),
                href: href(
                    Scope {
                        repository: id,
                        ..scope
                    },
                    "",
                ),
            })
            .collect(),
        none: if names_read {
            "No repositories"
        } else {
            "Repositories could not be read."
        },
    };
    let reason = Chip {
        label: "Reason",
        value: REASONS
            .iter()
            .find(|(key, _)| *key == scope.kind)
            .map(|(_, label)| label.to_string()),
        clear: href(Scope { kind: "", ..scope }, ""),
        options: REASONS
            .iter()
            .map(|(key, label)| ChipOption {
                label: label.to_string(),
                href: href(Scope { kind: key, ..scope }, ""),
            })
            .collect(),
        none: "",
    };
    vec![repository, reason]
}

/// The page of `scope` from `cursor`, with `banner` over it, answered with `status`. Its shell bell is the plain link
/// to this page: the page lists the inbox itself.
async fn render(
    portal: &Portal,
    session: &Session,
    scope: Scope<'_>,
    cursor: &str,
    banner: Option<Banner>,
    status: StatusCode,
) -> Response {
    let token = token(session).await;
    let filter = scope.filter();
    let tab = scope.tab;
    let inbox = portal.gateway.inbox(&token);
    let (listed, names, counts) = tokio::join!(
        inbox.list(&filter, cursor, PAGE),
        portal.gateway.repository_names(&token),
        shell::counts(&portal, &session)
    );
    let (mut names, names_read) = match names {
        Ok((by_id, more)) => (
            Names {
                by_id,
                more,
                failed: false,
            },
            true,
        ),
        Err(error) => {
            crate::read_budget::failed("the repository names of the notifications page", &error);
            let names = Names {
                failed: true,
                ..Names::default()
            };
            (names, false)
        }
    };
    if let Ok(listed) = &listed {
        let shown = listed
            .items
            .iter()
            .map(|n| n.repository.as_str())
            .chain([scope.repository]);
        names.complete(portal, session, shown).await;
    }
    let first = (!cursor.is_empty()).then(|| href(scope, ""));
    let (rows, newest, unread, next) = match listed {
        Ok(listed) => {
            let now = now_ms();
            let next = (!listed.next_cursor.is_empty()).then(|| href(scope, &listed.next_cursor));
            let rows = listed.items.into_iter().map(|n| row(n, &names, now));
            (Some(days(rows)), listed.newest, Some(listed.unread), next)
        }
        Err(error) => {
            crate::read_budget::failed(&format!("the notifications of {}", session.user_id), &error);
            (None, String::new(), None, None)
        }
    };
    let tabs = TABS
        .iter()
        .map(|(key, label)| Tab {
            label,
            href: href(Scope { tab: key, ..scope }, ""),
            on: *key == tab,
            count: unread.filter(|_| *key == "unread"),
        })
        .collect();
    let shows_unread = rows.iter().flatten().flat_map(|day| &day.rows).any(|row| row.unread);
    let model = NotificationsPage {
        title: "Notifications",
        user: Some(
            User::new(&session.handle, &session.csrf)
                .with_profile_name(session.profile_name())
                .with_unread(unread)
                .with_counts(counts),
        ),
        nav: "notifications",
        tab,
        tabs,
        chips: chips(scope, &names.by_id, names_read),
        repository: scope.repository.to_string(),
        kind: scope.kind.to_string(),
        banner,
        days: rows,
        newest,
        unread: unread.unwrap_or(0),
        filtered: !scope.repository.is_empty() || !scope.kind.is_empty(),
        shows_unread,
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
    let params = params.map(|Query(params)| params).unwrap_or(Params {
        tab: None,
        cursor: None,
        repository: None,
        kind: None,
    });
    let (repository, kind) = (params.repository.unwrap_or_default(), params.kind.unwrap_or_default());
    let scope = Scope::of(params.tab.as_deref(), &repository, &kind);
    render(
        &portal,
        &session,
        scope,
        &params.cursor.unwrap_or_default(),
        None,
        StatusCode::OK,
    )
    .await
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct MarkForm {
    csrf: Option<String>,
    tab: String,
    /// The page's filters, kept on the way back; Mark all as read stamps only the rows they keep.
    repository: String,
    kind: String,
    /// The newest position of the page the form was on (Mark all as read only).
    up_to: String,
}

impl MarkForm {
    fn scope(&self) -> Scope<'_> {
        Scope::of(Some(&self.tab), &self.repository, &self.kind)
    }
}

/// 303 back to `scope` when the op took `sent`; else the page with the refusal's banner, or the page of its own that
/// an error that is no refusal answers. The op is never sent again.
async fn answered(
    portal: &Portal,
    session: &Session,
    scope: Scope<'_>,
    sent: Result<(), OpError>,
    doing: &str,
) -> Response {
    let error = match sent {
        Ok(()) => return Redirect::to(&href(scope, "")).into_response(),
        Err(error) => error,
    };
    let (status, banner) = match &error {
        OpError::NotFound => (
            StatusCode::NOT_FOUND,
            Banner::err("That notification is not in your inbox."),
        ),
        OpError::Invalid(reason) => (
            StatusCode::BAD_REQUEST,
            Banner::err(format!("{doing} was refused: {reason}")),
        ),
        OpError::Conflict(reason) => (
            StatusCode::CONFLICT,
            Banner::err(format!("{doing} was refused: {reason}")),
        ),
        OpError::Forbidden(reason) => (
            StatusCode::FORBIDDEN,
            Banner::err(format!("{doing} was refused: {reason}")),
        ),
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err(format!("{doing} is unavailable right now. Try again later.")),
        ),
        OpError::Unauthorized | OpError::Failed(_) => {
            return failed(portal, Some(session), &BrowseError::from(error)).await
        }
    };
    tracing::warn!("{doing} for {} refused: {error}", session.user_id);
    render(portal, session, scope, "", Some(banner), status).await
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
    let token = token(&session).await;
    let sent = portal.gateway.inbox(&token).mark_read(&id).await;
    answered(&portal, &session, form.scope(), sent, "Marking as read").await
}

async fn mark_all_read(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<MarkForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("mark all as read refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let token = token(&session).await;
    let scope = form.scope();
    let sent = portal
        .gateway
        .inbox(&token)
        .mark_all_read(&form.up_to, &scope.filter())
        .await;
    answered(&portal, &session, scope, sent, "Marking all as read").await
}

#[cfg(test)]
#[path = "notifications_pages_tests.rs"]
mod tests;
