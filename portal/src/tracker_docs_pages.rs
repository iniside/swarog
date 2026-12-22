//! Tracker document list (`GET /t/{key}/docs`), document detail (`GET /t/{key}/docs/{slug}`),
//! signed-in document decision recording (`POST /t/{key}/docs/{slug}/decision`) and status setting
//! (`POST /t/{key}/docs/{slug}/status`); the same under the project's
//! repository (`/r/{id}/docs`, `/r/{id}/docs/{slug}`, `POST /r/{id}/docs/{slug}/decision` and `.../status`).

#[path = "tracker_docs_view.rs"]
pub(crate) mod view;

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Deserialize;

use crate::browse_pages::{failed, now_ms, page, signed_in, COUNT_BUDGET};
use crate::cursor_trail::trail_of;
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{
    CommitFilter, CommitPage, DecisionPage, RecordDecision, RevisionPage, Vocabulary, DEFAULT_PAGE_LIMIT, DOC_STATUSES,
    MAX_REVISION_PAGE,
};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::read_budget;
use crate::session::Session;
use crate::tracker_pages::{
    banner_of, known_or_read, project_base, project_not_found, split_place, state_tone, valid_project_key,
    InRepository, ProjectChrome,
};
use crate::{markdown, Portal};

use view::{
    build_type_chips, commit_row, doc_href, doc_row, doc_status_tone, docs_href, docs_pager, format_ago, format_utc,
    item_href, plan_edit_panel, section_pager, step_rows, step_state_counts, valid_slug, DocAddressRow, DocCommitRow,
    DocDecisionForm, DocDecisionView, DocDetailPage, DocParams, DocQueryState, DocRevisionRow, DocStatusChangeView,
    DocStatusForm, DocView, DocsPage, DocsParams, StatusOption,
};

pub(crate) const TEMPLATES: [(&str, &str); 2] = [
    ("tracker-docs.html", include_str!("templates/tracker-docs.html")),
    ("tracker-doc.html", include_str!("templates/tracker-doc.html")),
];

/// Public tracker document read routes, mounted unconditionally with `optional_session` + `anonymous_limiter`.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/t/{key}/docs", get(docs_list))
        .route("/t/{key}/docs/{slug}", get(doc_detail))
        .route("/r/{id}/docs", get(docs_list))
        .route("/r/{id}/docs/{slug}", get(doc_detail))
}

/// Signed-in tracker document mutation routes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/t/{key}/docs/{slug}/decision", post(record_decision))
        .route("/r/{id}/docs/{slug}/decision", post(record_decision))
        .route("/t/{key}/docs/{slug}/status", post(set_status))
        .route("/r/{id}/docs/{slug}/status", post(set_status))
}

/// The path of a docs page: `/t/{key}/docs[/{slug}]`, or `/r/{id}/docs[/{slug}]` under the project's repository.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct DocsPath {
    pub(crate) key: Option<String>,
    pub(crate) id: Option<String>,
    pub(crate) slug: String,
}

/// A docs page's project key and, under the repository, the repository with its project.
pub(crate) struct DocsAt {
    pub(crate) key: String,
    pub(crate) repo: Option<InRepository>,
}

impl DocsAt {
    /// Resolves `path`: under `/r/{id}` the repository opens with its project ([`InRepository::open`]). Answers the
    /// page a failure shows.
    pub(crate) async fn find(
        portal: &Portal,
        session: Option<&Session>,
        path: &DocsPath,
    ) -> Result<Self, Box<Response>> {
        match path {
            DocsPath { key: Some(key), .. } => Ok(Self {
                key: key.clone(),
                repo: None,
            }),
            DocsPath { id: Some(id), .. } => {
                let repo = InRepository::open(portal, session, id).await?;
                Ok(Self {
                    key: repo.project.key.clone(),
                    repo: Some(repo),
                })
            }
            _ => Err(Box::new(project_not_found(portal, signed_in(portal, session).await))),
        }
    }

    /// The project's docs list this page belongs to: `/t/{key}/docs` or `/r/{id}/docs`.
    pub(crate) fn docs_base(&self) -> String {
        format!(
            "{}/docs",
            project_base(&self.key, self.repo.as_ref().map(|repo| repo.view.href.as_str()))
        )
    }
}

enum ReadPage<T> {
    Ok(T),
    Invalid(String),
    NotFound,
}

async fn read_vocabulary(tracker: &Tracker<'_>) -> Vocabulary {
    read_budget::within(COUNT_BUDGET, "the tracker vocabulary", tracker.vocabulary())
        .await
        .unwrap_or_default()
}

async fn read_revisions(
    tracker: &Tracker<'_>,
    project: &str,
    slug: &str,
    show: bool,
    cursor: &str,
) -> Option<ReadPage<RevisionPage>> {
    if !show && cursor.is_empty() {
        return None;
    }
    read_budget::within(COUNT_BUDGET, "the document's revisions", async {
        match tracker
            .document_revisions(project, slug, cursor, MAX_REVISION_PAGE)
            .await
        {
            Ok(page) => Ok(ReadPage::Ok(page)),
            Err(OpError::Invalid(msg)) => Ok(ReadPage::Invalid(msg)),
            Err(OpError::NotFound) => Ok(ReadPage::NotFound),
            Err(error) => Err(error),
        }
    })
    .await
}

async fn read_commits(
    tracker: &Tracker<'_>,
    project: &str,
    slug: &str,
    all: bool,
    cursor: &str,
) -> Option<ReadPage<CommitPage>> {
    if !all && cursor.is_empty() {
        return None;
    }
    let filter = CommitFilter {
        project,
        plan: slug,
        ..CommitFilter::default()
    };
    read_budget::within(COUNT_BUDGET, "the document's commits", async {
        match tracker.commits(&filter, cursor, DEFAULT_PAGE_LIMIT).await {
            Ok(page) => Ok(ReadPage::Ok(page)),
            Err(OpError::Invalid(msg)) => Ok(ReadPage::Invalid(msg)),
            Err(OpError::NotFound) => Ok(ReadPage::NotFound),
            Err(error) => Err(error),
        }
    })
    .await
}

async fn read_decisions(
    tracker: &Tracker<'_>,
    project: &str,
    slug: &str,
    all: bool,
    cursor: &str,
) -> Option<ReadPage<DecisionPage>> {
    if !all && cursor.is_empty() {
        return None;
    }
    let query = format!("doc:{slug}");
    read_budget::within(COUNT_BUDGET, "the document's decisions", async {
        match tracker.decisions(project, &query, cursor, DEFAULT_PAGE_LIMIT).await {
            Ok(page) => Ok(ReadPage::Ok(page)),
            Err(OpError::Invalid(msg)) => Ok(ReadPage::Invalid(msg)),
            Err(OpError::NotFound) => Ok(ReadPage::NotFound),
            Err(error) => Err(error),
        }
    })
    .await
}

async fn docs_list(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(path): Path<DocsPath>,
    params: Result<Query<DocsParams>, QueryRejection>,
) -> Response {
    let at = match DocsAt::find(&portal, session.as_deref(), &path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let DocsAt { key, repo } = at;
    let (known, repo_view) = split_place(repo);
    let DocsParams {
        doc_type,
        q,
        cursor,
        trail,
    } = params.ok().map(|Query(p)| p).unwrap_or_default();
    let doc_type = doc_type.unwrap_or_default();
    let query = q.unwrap_or_default();
    let cursor = cursor.unwrap_or_default();
    let trail = trail_of(trail.as_deref().unwrap_or_default());
    let bearer = match session.as_deref() {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let (project, vocabulary, listed, user) = tokio::join!(
        known_or_read(&tracker, &key, known),
        read_vocabulary(&tracker),
        tracker.list_documents(&key, &doc_type, &query, &cursor, DEFAULT_PAGE_LIMIT),
        signed_in(&portal, session.as_deref()),
    );
    let project = match project {
        Ok(project) if valid_project_key(&project.key) => project,
        Ok(project) => {
            let error = BrowseError::Failed(format!("tracker.get answered invalid key {:?}", project.key));
            return failed(&portal, session.as_deref(), &error).await;
        }
        Err(OpError::NotFound) => return project_not_found(&portal, user),
        Err(error) => return failed(&portal, session.as_deref(), &BrowseError::from(error)).await,
    };
    let chrome = ProjectChrome::placed(&project, user.is_some(), repo_view);
    let base_href = chrome.docs_href.clone();
    let all_types_href = docs_href(&base_href, "", &query, "", &[]);
    let type_chips = build_type_chips(&base_href, &doc_type, &query, &vocabulary);
    match listed {
        Ok(listed) => {
            let now = now_ms();
            let (prev, next) = docs_pager(&base_href, &doc_type, &query, &cursor, &trail, &listed.next);
            let rows = listed
                .documents
                .into_iter()
                .map(|d| doc_row(&base_href, d, now))
                .collect();
            let model = DocsPage {
                title: format!("{} docs", chrome.key),
                user,
                nav: "tracker",
                tab: "docs",
                project: chrome,
                base_href,
                query,
                doc_type,
                all_types_href,
                type_chips,
                banner: None,
                rows,
                prev,
                next,
            };
            page(&portal, "tracker-docs.html", &model)
        }
        Err(OpError::NotFound) => project_not_found(&portal, user),
        Err(OpError::Invalid(reason)) => {
            let model = DocsPage {
                title: format!("{} docs", chrome.key),
                user,
                nav: "tracker",
                tab: "docs",
                project: chrome,
                base_href,
                query,
                doc_type,
                all_types_href,
                type_chips,
                banner: Some(Banner::err(reason)),
                rows: Vec::new(),
                prev: None,
                next: None,
            };
            let mut response = page(&portal, "tracker-docs.html", &model);
            if response.status() == StatusCode::OK {
                *response.status_mut() = StatusCode::BAD_REQUEST;
            }
            response
        }
        Err(error) => failed(&portal, session.as_deref(), &BrowseError::from(error)).await,
    }
}

async fn doc_detail(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(path): Path<DocsPath>,
    params: Result<Query<DocParams>, QueryRejection>,
) -> Response {
    let session = session.as_deref();
    let params = params.ok().map(|Query(p)| p).unwrap_or_default();
    let at = match DocsAt::find(&portal, session, &path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    render_doc(&portal, session, at, &path.slug, params, Page::default()).await
}

/// What a refused POST hands back to the page: the forms as posted, the banner and the status code.
#[derive(Default)]
pub(crate) struct Page {
    pub(crate) kept_decision: Option<DocDecisionForm>,
    /// The status the refused status form asked for.
    pub(crate) kept_status: Option<String>,
    pub(crate) refusal: Option<(StatusCode, Banner)>,
}

pub(crate) async fn render_doc(
    portal: &Portal,
    session: Option<&Session>,
    at: DocsAt,
    slug: &str,
    params: DocParams,
    kept: Page,
) -> Response {
    let Page {
        kept_decision,
        kept_status,
        refusal,
    } = kept;
    let (mut status, mut banner) = match refusal {
        Some((status, banner)) => (status, Some(banner)),
        None => (StatusCode::OK, None),
    };
    let DocsAt { key, repo } = at;
    let key = key.as_str();
    let (known, repo_view) = split_place(repo);
    let qstate = DocQueryState::from_params(&params);
    let bearer = match session {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let (project, detail, revisions_res, commits_res, decisions_res, user) = tokio::join!(
        known_or_read(&tracker, key, known),
        tracker.get_document(key, slug),
        read_revisions(&tracker, key, slug, qstate.revisions_show, &qstate.revisions_cursor),
        read_commits(&tracker, key, slug, qstate.commits_all, &qstate.commits_cursor),
        read_decisions(&tracker, key, slug, qstate.decisions_all, &qstate.decisions_cursor),
        signed_in(portal, session),
    );
    let project = match project {
        Ok(project) if valid_project_key(&project.key) => project,
        Ok(project) => {
            let error = BrowseError::Failed(format!("tracker.get answered invalid key {:?}", project.key));
            return failed(portal, session, &error).await;
        }
        Err(OpError::NotFound) => return project_not_found(portal, user),
        Err(error) => return failed(portal, session, &BrowseError::from(error)).await,
    };
    let detail = match detail {
        Ok(detail) if valid_slug(&detail.document.slug) => detail,
        Ok(detail) => {
            let error = BrowseError::Failed(format!(
                "tracker.getDocument answered invalid slug {:?}",
                detail.document.slug
            ));
            return failed(portal, session, &error).await;
        }
        Err(OpError::NotFound | OpError::Invalid(_)) => return project_not_found(portal, user),
        Err(error) => return failed(portal, session, &BrowseError::from(error)).await,
    };

    let chrome = ProjectChrome::placed(&project, user.is_some(), repo_view);
    let href = doc_href(&chrome.docs_href, &detail.document.slug);
    let mut invalid_cursor = |msg: String| {
        if banner.is_none() {
            banner = Some(Banner::err(msg));
            if status == StatusCode::OK {
                status = StatusCode::BAD_REQUEST;
            }
        }
    };

    let (revisions, revisions_next) = match revisions_res {
        Some(ReadPage::Ok(page)) => (page.revisions, page.next),
        Some(ReadPage::Invalid(msg)) => {
            invalid_cursor(msg);
            (Vec::new(), String::new())
        }
        Some(ReadPage::NotFound) | None => (Vec::new(), String::new()),
    };

    let (commits, commits_next, commits_all_href) = match commits_res {
        Some(ReadPage::Ok(page)) => (page.commits, page.next, None),
        Some(ReadPage::Invalid(msg)) => {
            invalid_cursor(msg);
            (detail.commits.clone(), String::new(), None)
        }
        Some(ReadPage::NotFound) => (detail.commits.clone(), String::new(), None),
        None => {
            let all_href = detail.more_commits.then(|| {
                let mut copy = qstate.clone();
                copy.commits_all = true;
                copy.commits_cursor.clear();
                copy.commits_trail.clear();
                copy.href(&href)
            });
            (detail.commits.clone(), String::new(), all_href)
        }
    };

    let (decisions, decisions_next, decisions_all_href) = match decisions_res {
        Some(ReadPage::Ok(page)) => (page.decisions, page.next, None),
        Some(ReadPage::Invalid(msg)) => {
            invalid_cursor(msg);
            (detail.decisions.clone(), String::new(), None)
        }
        Some(ReadPage::NotFound) => (detail.decisions.clone(), String::new(), None),
        None => {
            let all_href = detail.more_decisions.then(|| {
                let mut copy = qstate.clone();
                copy.decisions_all = true;
                copy.decisions_cursor.clear();
                copy.decisions_trail.clear();
                copy.href(&href)
            });
            (detail.decisions.clone(), String::new(), all_href)
        }
    };

    let revisions_show_href = {
        let mut copy = qstate.clone();
        copy.revisions_show = true;
        copy.revisions_cursor.clear();
        copy.revisions_trail.clear();
        copy.href(&href)
    };

    let decisions_pager = section_pager(
        &href,
        &qstate,
        &qstate.decisions_cursor,
        &qstate.decisions_trail,
        &decisions_next,
        |s, c, t| {
            s.decisions_cursor = c;
            s.decisions_trail = t;
        },
    );
    let commits_pager = section_pager(
        &href,
        &qstate,
        &qstate.commits_cursor,
        &qstate.commits_trail,
        &commits_next,
        |s, c, t| {
            s.commits_cursor = c;
            s.commits_trail = t;
        },
    );
    let revisions_pager = section_pager(
        &href,
        &qstate,
        &qstate.revisions_cursor,
        &qstate.revisions_trail,
        &revisions_next,
        |s, c, t| {
            s.revisions_cursor = c;
            s.revisions_trail = t;
        },
    );

    let now = now_ms();
    let steps_total = detail.steps.len();
    let steps_done = detail.steps.iter().filter(|s| s.state == "done").count();
    let counts = step_state_counts(&detail.steps);
    let steps = step_rows(&chrome, detail.document.structured, detail.steps);
    let plan_edit = plan_edit_panel(
        detail.document.structured,
        user.is_some() && chrome.can_write,
        &href,
        &detail.document,
        &steps,
    );
    let addresses: Vec<DocAddressRow> = detail
        .addresses
        .into_iter()
        .map(|a| DocAddressRow {
            href: item_href(&chrome, &a.key),
            key: a.key,
            title: a.title,
            state_tone: state_tone(&a.state),
            state: a.state,
        })
        .collect();
    let decisions: Vec<DocDecisionView> = decisions
        .into_iter()
        .map(|d| DocDecisionView {
            what: d.what,
            quote: d.quote,
            decided_by: d.decided_by,
            recorded_by: d.recorded_by,
            on_behalf_of: d.on_behalf_of,
            model: d.model,
            decided_ago: format_ago(&d.decided_at, now),
        })
        .collect();
    let commits: Vec<DocCommitRow> = commits.into_iter().map(|c| commit_row(&chrome, c, now)).collect();
    let revisions: Vec<DocRevisionRow> = revisions
        .into_iter()
        .map(|r| DocRevisionRow {
            version: r.version,
            title: r.title,
            author: r.author,
            on_behalf_of: r.on_behalf_of,
            model: r.model,
            at: format_utc(&r.at),
        })
        .collect();

    let doc_view = DocView {
        slug: detail.document.slug.clone(),
        href,
        title: detail.document.title,
        doc_type: detail.document.doc_type,
        status_tone: doc_status_tone(&detail.document.status),
        status: detail.document.status,
        version: detail.document.version,
        body_html: markdown::render_plain(&detail.document.body),
        created_by: detail.document.created_by,
        updated_by: detail.document.updated_by,
        on_behalf_of: detail.document.on_behalf_of,
        model: detail.document.model,
        created_at: format_utc(&detail.document.created_at),
        updated_at: format_utc(&detail.document.updated_at),
        updated_ago: format_ago(&detail.document.updated_at, now),
        status_change: detail.document.status_change.map(|c| DocStatusChangeView {
            changed_by: c.changed_by,
            on_behalf_of: c.on_behalf_of,
            model: c.model,
            at: format_utc(&c.changed_at),
        }),
    };
    let chosen = kept_status.unwrap_or_else(|| doc_view.status.clone());
    // Approval is the project admin's (`trackerapi::Items::set_document_status`): a writer is offered no move into
    // `in progress`, and no form at all on a plan that is `in progress` or `done`.
    let can_admin = chrome.can_admin;
    let status_form = can_admin || !matches!(doc_view.status.as_str(), "in progress" | "done");
    let status_options = DOC_STATUSES
        .iter()
        .filter(|&&name| can_admin || name != "in progress")
        .map(|&name| StatusOption {
            name,
            selected: name == chosen,
        })
        .collect();

    let model = DocDetailPage {
        title: detail.document.slug,
        user,
        nav: "tracker",
        tab: "docs",
        project: chrome,
        doc: doc_view,
        steps_total,
        steps_done,
        step_state_counts: counts,
        steps,
        plan_edit,
        addresses,
        decisions,
        decisions_all_href,
        decisions_pager,
        commits,
        commits_all_href,
        commits_pager,
        revisions_shown: qstate.revisions_show,
        revisions_show_href,
        revisions,
        revisions_pager,
        banner,
        decision_form: kept_decision.unwrap_or_default(),
        status_options,
        status_form,
    };
    let mut response = page(portal, "tracker-doc.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn record_decision(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<DocsPath>,
    Form(form): Form<DocDecisionForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker document decision refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let slug = path.slug.as_str();
    if !valid_slug(slug) || path.key.as_deref().is_some_and(|key| !valid_project_key(key)) {
        return project_not_found(&portal, signed_in(&portal, Some(&session)).await);
    }
    let at = match DocsAt::find(&portal, Some(&session), &path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    let payload = RecordDecision {
        decided_by: form.decided_by.trim(),
        what: form.what.trim(),
        quote: form.quote.trim(),
        on_behalf_of: form.on_behalf_of.trim(),
        model: form.model.trim(),
    };
    let error = match portal
        .gateway
        .tracker(Some(&bearer))
        .document_decision(&key, slug, &payload)
        .await
    {
        Ok(_) => return Redirect::to(&doc_href(&at.docs_base(), slug)).into_response(),
        Err(error) => error,
    };
    let Some((status, banner)) = banner_of(&error, "Recording decisions is unavailable right now. Try again later.")
    else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    if status == StatusCode::NOT_FOUND {
        return project_not_found(&portal, signed_in(&portal, Some(&session)).await);
    }
    tracing::warn!("tracker document decision on {key:?}/{slug:?} refused: {error}");
    let kept = Page {
        kept_decision: Some(form),
        refusal: Some((status, banner)),
        ..Page::default()
    };
    render_doc(&portal, Some(&session), at, slug, DocParams::default(), kept).await
}

async fn set_status(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<DocsPath>,
    Form(form): Form<DocStatusForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker document status refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let slug = path.slug.as_str();
    if !valid_slug(slug) || path.key.as_deref().is_some_and(|key| !valid_project_key(key)) {
        return project_not_found(&portal, signed_in(&portal, Some(&session)).await);
    }
    let at = match DocsAt::find(&portal, Some(&session), &path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    let error = match portal
        .gateway
        .tracker(Some(&bearer))
        .set_document_status(&key, slug, form.from_status.trim(), form.status.trim())
        .await
    {
        Ok(_) => return Redirect::to(&doc_href(&at.docs_base(), slug)).into_response(),
        Err(error) => error,
    };
    let Some((status, banner)) = banner_of(&error, "Setting the status is unavailable right now. Try again later.")
    else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    if status == StatusCode::NOT_FOUND {
        return project_not_found(&portal, signed_in(&portal, Some(&session)).await);
    }
    tracing::warn!("tracker document status on {key:?}/{slug:?} refused: {error}");
    let kept = Page {
        kept_status: Some(form.status),
        refusal: Some((status, banner)),
        ..Page::default()
    };
    render_doc(&portal, Some(&session), at, slug, DocParams::default(), kept).await
}

#[cfg(test)]
#[path = "tracker_docs_pages_tests.rs"]
pub(crate) mod tests;
