//! The milestone form and writes: `GET /r/{id}/roadmap/new` and `.../{milestone}/edit`, and the signed-in POSTs that
//! create, edit, close, reopen and delete a milestone, each sent at the version the page showed.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Serialize;

use crate::browse_pages::{failed, page, signed_in};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{Milestone, MilestoneEdit, NewMilestone};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::session::Session;
use crate::tracker_milestone_pages::{refusal, render_page, MilestoneForm};
use crate::tracker_pages::{encode_key, project_not_found, InRepository, ProjectChrome};
use crate::views::User;
use crate::Portal;

/// The forms and the writes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/roadmap/new", get(new_page).post(create))
        .route("/r/{id}/roadmap/{milestone}/edit", get(edit_page).post(edit))
        .route("/r/{id}/roadmap/{milestone}/close", post(close))
        .route("/r/{id}/roadmap/{milestone}/reopen", post(reopen))
        .route("/r/{id}/roadmap/{milestone}/delete", post(delete))
}

// ---- the form ----

#[derive(Serialize)]
struct FormValues {
    title: String,
    description: String,
    due_date: String,
}

#[derive(Serialize)]
struct FormPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    roadmap_href: String,
    /// `new` or `edit`.
    mode: &'static str,
    action: String,
    cancel_href: String,
    /// The version an edit is sent at.
    version: Option<i64>,
    state: String,
    state_tone: &'static str,
    form: FormValues,
    title_error: Option<String>,
    banner: Option<Banner>,
    /// A reader's GET: the banner stands alone, without the form.
    hidden: bool,
    /// The Reload link of the conflict banner: the edit page again.
    reload_href: Option<String>,
}

struct FormState<'a> {
    /// The milestone an edit changes, as it is now; none for a new one.
    milestone: Option<&'a Milestone>,
    /// The version the form was read at.
    version: Option<i64>,
    values: FormValues,
    title_error: Option<String>,
    refused: Option<(StatusCode, Banner)>,
}

async fn render_form(portal: &Portal, session: &Session, opened: InRepository, form: FormState<'_>) -> Response {
    render_form_for(portal, session, opened, form, false).await
}

/// The form; with `writers_only` (a GET) a reader gets the Forbidden banner and no form, as a save would.
async fn render_form_for(
    portal: &Portal,
    session: &Session,
    opened: InRepository,
    mut form: FormState<'_>,
    writers_only: bool,
) -> Response {
    let InRepository { view: repo, project } = opened;
    let user = signed_in(portal, Some(session)).await;
    let chrome = ProjectChrome::in_repository(&project, user.is_some(), repo);
    let hidden = writers_only && !(user.is_some() && chrome.can_write);
    if hidden {
        form.refused = Some((
            StatusCode::FORBIDDEN,
            Banner::err(format!(
                "Forbidden: you need write access to {} to change its milestones.",
                chrome.key
            )),
        ));
    }
    let base = format!("{}/roadmap", chrome.base);
    let (status, banner) = match form.refused {
        Some((status, banner)) => (status, Some(banner)),
        None => (
            if form.title_error.is_some() {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::OK
            },
            None,
        ),
    };
    let (mode, action, cancel_href, state, reload_href, title) = match form.milestone {
        Some(m) => {
            let page_href = format!("{base}/{}", encode_key(&m.id));
            (
                "edit",
                format!("{page_href}/edit"),
                page_href.clone(),
                m.state.clone(),
                banner
                    .as_ref()
                    .is_some_and(|_| status == StatusCode::CONFLICT)
                    .then(|| format!("{page_href}/edit")),
                format!("Edit {} - {} roadmap", m.title, chrome.key),
            )
        }
        None => (
            "new",
            format!("{base}/new"),
            base.clone(),
            String::new(),
            None,
            format!("New milestone - {} roadmap", chrome.key),
        ),
    };
    let model = FormPage {
        title,
        user,
        nav: "tracker",
        tab: "roadmap",
        roadmap_href: base,
        mode,
        action,
        cancel_href,
        version: form.version,
        state_tone: if state == "closed" { "plain" } else { "info" },
        state,
        form: form.values,
        title_error: form.title_error,
        banner,
        hidden,
        reload_href,
        project: chrome,
    };
    let mut response = page(portal, "repo-milestone-form.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

fn values_of(m: &Milestone) -> FormValues {
    FormValues {
        title: m.title.clone(),
        description: m.description.clone(),
        due_date: m.due_date.clone(),
    }
}

async fn new_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
) -> Response {
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return answer,
    };
    let state = FormState {
        milestone: None,
        version: None,
        values: FormValues {
            title: String::new(),
            description: String::new(),
            due_date: String::new(),
        },
        title_error: None,
        refused: None,
    };
    render_form_for(&portal, &session, opened, state, true).await
}

/// A title the module refused as taken: the form's own message on the Title field.
fn taken(error: &OpError, key: &str, title: &str) -> Option<String> {
    match error {
        OpError::Invalid(reason) if reason.starts_with("title") && reason.contains("taken") => Some(format!(
            "{key} already has a milestone named \"{title}\". Pick another title."
        )),
        _ => None,
    }
}

async fn create(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<MilestoneForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("milestone create refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return answer,
    };
    let title = form.title.trim().to_string();
    let values = FormValues {
        title: title.clone(),
        description: form.description.replace("\r\n", "\n"),
        due_date: form.due_date.trim().to_string(),
    };
    if title.is_empty() {
        let state = FormState {
            milestone: None,
            version: None,
            values,
            title_error: Some("Enter a title.".to_string()),
            refused: None,
        };
        return render_form(&portal, &session, opened, state).await;
    }
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let key = opened.project.key.clone();
    let new = NewMilestone {
        title: &values.title,
        description: &values.description,
        due_date: &values.due_date,
        roadmap: None,
        on_behalf_of: "",
        model: "",
    };
    let error = match tracker.create_milestone(&key, &new).await {
        Ok(made) => {
            return Redirect::to(&format!("{}/roadmap/{}", opened.view.href, encode_key(&made.id))).into_response()
        }
        Err(error) => error,
    };
    if let Some(message) = taken(&error, &key, &title) {
        let state = FormState {
            milestone: None,
            version: None,
            values,
            title_error: Some(message),
            refused: None,
        };
        return render_form(&portal, &session, opened, state).await;
    }
    let refused = match refusal(&portal, &session, &tracker, &key, "", None, error).await {
        Ok(refused) => refused,
        Err(answer) => return *answer,
    };
    let state = FormState {
        milestone: None,
        version: None,
        values,
        title_error: None,
        refused: Some(refused),
    };
    render_form(&portal, &session, opened, state).await
}

/// The milestone `milestone` as it is now, or the page a failed read answers.
async fn read_milestone(
    portal: &Portal,
    session: &Session,
    tracker: &Tracker<'_>,
    project: &str,
    milestone: &str,
) -> Result<Milestone, Box<Response>> {
    match tracker.get_milestone(project, milestone).await {
        Ok(detail) => Ok(detail.row.milestone),
        Err(OpError::NotFound | OpError::Invalid(_)) => Err(Box::new(project_not_found(
            portal,
            signed_in(portal, Some(session)).await,
        ))),
        Err(error) => Err(Box::new(failed(portal, Some(session), &BrowseError::from(error)).await)),
    }
}

async fn edit_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, milestone)): Path<(String, String)>,
) -> Response {
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return answer,
    };
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let current = match read_milestone(&portal, &session, &tracker, &opened.project.key, &milestone).await {
        Ok(current) => current,
        Err(answer) => return *answer,
    };
    let state = FormState {
        values: values_of(&current),
        version: Some(current.version),
        milestone: Some(&current),
        title_error: None,
        refused: None,
    };
    render_form_for(&portal, &session, opened, state, true).await
}

async fn edit(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, milestone)): Path<(String, String)>,
    Form(form): Form<MilestoneForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("milestone edit refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return answer,
    };
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let key = opened.project.key.clone();
    let current = match read_milestone(&portal, &session, &tracker, &key, &milestone).await {
        Ok(current) => current,
        Err(answer) => return *answer,
    };
    let seen = form.expected_version.trim().parse::<i64>().ok();
    let title = form.title.trim().to_string();
    let values = FormValues {
        title: title.clone(),
        description: form.description.replace("\r\n", "\n"),
        due_date: form.due_date.trim().to_string(),
    };
    let rerun = |values: FormValues, title_error: Option<String>, refused: Option<(StatusCode, Banner)>| FormState {
        milestone: Some(&current),
        version: seen,
        values,
        title_error,
        refused,
    };
    let Some(version) = seen else {
        let refused = (
            StatusCode::BAD_REQUEST,
            Banner::err("The form did not carry the milestone version. Reload and try again."),
        );
        let state = rerun(values, None, Some(refused));
        return render_form(&portal, &session, opened, state).await;
    };
    if title.is_empty() {
        let state = rerun(values, Some("Enter a title.".to_string()), None);
        return render_form(&portal, &session, opened, state).await;
    }
    // Only what changed is sent; a description or a due date submitted empty after being set is cleared.
    let mut clear: Vec<String> = Vec::new();
    if values.description.is_empty() && !current.description.is_empty() {
        clear.push("description".to_string());
    }
    if values.due_date.is_empty() && !current.due_date.is_empty() {
        clear.push("due_date".to_string());
    }
    let changed_title = if title != current.title { title.as_str() } else { "" };
    let changed_description = if values.description != current.description {
        values.description.as_str()
    } else {
        ""
    };
    let changed_due = if values.due_date != current.due_date {
        values.due_date.as_str()
    } else {
        ""
    };
    let target = format!("{}/roadmap/{}", opened.view.href, encode_key(&current.id));
    if changed_title.is_empty() && changed_description.is_empty() && changed_due.is_empty() && clear.is_empty() {
        return Redirect::to(&target).into_response();
    }
    let changes = MilestoneEdit {
        expected_version: version,
        title: changed_title,
        description: changed_description,
        due_date: changed_due,
        roadmap: None,
        clear: &clear,
        on_behalf_of: "",
        model: "",
    };
    let error = match tracker.edit_milestone(&key, &milestone, &changes).await {
        Ok(_) => return Redirect::to(&target).into_response(),
        Err(error) => error,
    };
    if let Some(message) = taken(&error, &key, &title) {
        let state = rerun(values, Some(message), None);
        return render_form(&portal, &session, opened, state).await;
    }
    let refused = match refusal(&portal, &session, &tracker, &key, &milestone, seen, error).await {
        Ok(refused) => refused,
        Err(answer) => return *answer,
    };
    let state = rerun(values, None, Some(refused));
    render_form(&portal, &session, opened, state).await
}

// ---- close, reopen, delete ----

#[derive(Clone, Copy)]
enum Change {
    Close,
    Reopen,
    Delete,
}

async fn change(
    portal: Arc<Portal>,
    session: Arc<Session>,
    id: String,
    milestone: String,
    form: MilestoneForm,
    how: Change,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("milestone change refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return answer,
    };
    let Ok(version) = form.expected_version.trim().parse::<i64>() else {
        let refused = (
            StatusCode::BAD_REQUEST,
            Banner::err("The form did not carry the milestone version. Reload and try again."),
        );
        return render_page(&portal, Some(&session), opened, &milestone, Some(refused)).await;
    };
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let key = opened.project.key.clone();
    let done = match how {
        Change::Close => tracker
            .set_milestone_state(&key, &milestone, version, "closed")
            .await
            .map(|_| ()),
        Change::Reopen => tracker
            .set_milestone_state(&key, &milestone, version, "open")
            .await
            .map(|_| ()),
        Change::Delete => tracker.delete_milestone(&key, &milestone, version).await,
    };
    let error = match done {
        Ok(()) => {
            let roadmap = format!("{}/roadmap", opened.view.href);
            let target = match how {
                Change::Delete => roadmap,
                _ => format!("{roadmap}/{}", encode_key(&milestone)),
            };
            return Redirect::to(&target).into_response();
        }
        Err(error) => error,
    };
    let refused = match refusal(&portal, &session, &tracker, &key, &milestone, Some(version), error).await {
        Ok(refused) => refused,
        Err(answer) => return *answer,
    };
    render_page(&portal, Some(&session), opened, &milestone, Some(refused)).await
}

async fn close(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, milestone)): Path<(String, String)>,
    Form(form): Form<MilestoneForm>,
) -> Response {
    change(portal, session, id, milestone, form, Change::Close).await
}

async fn reopen(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, milestone)): Path<(String, String)>,
    Form(form): Form<MilestoneForm>,
) -> Response {
    change(portal, session, id, milestone, form, Change::Reopen).await
}

async fn delete(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, milestone)): Path<(String, String)>,
    Form(form): Form<MilestoneForm>,
) -> Response {
    change(portal, session, id, milestone, form, Change::Delete).await
}
