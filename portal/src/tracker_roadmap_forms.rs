//! The roadmap form and writes: `GET /r/{id}/roadmaps/new` and `.../{roadmap}/edit`, and the signed-in POSTs that create, edit,
//! archive, reopen and delete a roadmap, each sent at the version the page showed. A failed write shows its banner on the
//! edit form; a write that works goes to the roadmap's page, and a delete to the Roadmap tab.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, page, signed_in};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_roadmap_types::{NewRoadmap, RoadmapDetail, RoadmapEdit};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::session::Session;
use crate::tracker_pages::{encode_key, project_not_found, InRepository, ProjectChrome};
use crate::views::User;
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 1] = [(
    "repo-roadmap-form.html",
    include_str!("templates/repo-roadmap-form.html"),
)];

/// The forms and the writes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/roadmaps/new", get(new_page).post(create))
        .route("/r/{id}/roadmaps/{roadmap}/edit", get(edit_page).post(edit))
        .route("/r/{id}/roadmaps/{roadmap}/archive", post(archive))
        .route("/r/{id}/roadmaps/{roadmap}/reopen", post(reopen))
        .route("/r/{id}/roadmaps/{roadmap}/delete", post(delete))
}

/// The body of every POST: the CSRF token, the version the page showed and the form's fields.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct RoadmapForm {
    csrf: Option<String>,
    expected_version: String,
    name: String,
    description: String,
}

#[derive(Serialize)]
struct FormValues {
    name: String,
    description: String,
}

/// The roadmap an edit changes, as it is now.
#[derive(Serialize)]
struct Current {
    name: String,
    href: String,
    state: String,
    state_tone: &'static str,
    /// Its milestones, open and closed.
    milestones: i64,
    delete_action: String,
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
    current: Option<Current>,
    form: FormValues,
    name_error: Option<String>,
    banner: Option<Banner>,
    /// A reader's GET: the banner stands alone, without the form.
    hidden: bool,
    /// The Reload link of the conflict banner: the edit page again.
    reload_href: Option<String>,
}

struct FormState<'a> {
    /// The roadmap an edit changes, as it is now; none for a new one.
    roadmap: Option<&'a RoadmapDetail>,
    /// The version the form was read at.
    version: Option<i64>,
    values: FormValues,
    name_error: Option<String>,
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
                "Forbidden: you need write access to {} to change its roadmaps.",
                chrome.key
            )),
        ));
    }
    let tab = format!("{}/roadmap", chrome.base);
    let (status, banner) = match form.refused {
        Some((status, banner)) => (status, Some(banner)),
        None => (
            if form.name_error.is_some() {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::OK
            },
            None,
        ),
    };
    let (mode, action, cancel_href, current, reload_href, title) = match form.roadmap {
        Some(detail) => {
            let roadmap = &detail.row.roadmap;
            let page_href = format!("{}/roadmaps/{}", chrome.base, encode_key(&roadmap.id));
            let archived = roadmap.state == "archived";
            (
                "edit",
                format!("{page_href}/edit"),
                page_href.clone(),
                Some(Current {
                    name: roadmap.name.clone(),
                    href: page_href.clone(),
                    state: roadmap.state.clone(),
                    state_tone: if archived { "plain" } else { "info" },
                    milestones: detail.row.open + detail.row.closed,
                    delete_action: format!("{page_href}/delete"),
                }),
                banner
                    .as_ref()
                    .is_some_and(|_| status == StatusCode::CONFLICT)
                    .then(|| format!("{page_href}/edit")),
                format!("Edit {} - {} roadmap", roadmap.name, chrome.key),
            )
        }
        None => (
            "new",
            format!("{}/roadmaps/new", chrome.base),
            tab.clone(),
            None,
            None,
            format!("New roadmap - {} roadmap", chrome.key),
        ),
    };
    let model = FormPage {
        title,
        user,
        nav: "tracker",
        tab: "roadmap",
        roadmap_href: tab,
        mode,
        action,
        cancel_href,
        version: form.version,
        current,
        form: form.values,
        name_error: form.name_error,
        banner,
        hidden,
        reload_href,
        project: chrome,
    };
    let mut response = page(portal, "repo-roadmap-form.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

fn values_of(detail: &RoadmapDetail) -> FormValues {
    FormValues {
        name: detail.row.roadmap.name.clone(),
        description: detail.row.roadmap.description.clone(),
    }
}

async fn new_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
) -> Response {
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    let state = FormState {
        roadmap: None,
        version: None,
        values: FormValues {
            name: String::new(),
            description: String::new(),
        },
        name_error: None,
        refused: None,
    };
    render_form_for(&portal, &session, opened, state, true).await
}

/// A name the module refused as taken: the form's own message on the Name field.
fn taken(error: &OpError, key: &str, name: &str) -> Option<String> {
    match error {
        OpError::Invalid(reason) if reason.starts_with("name") && reason.contains("taken") => Some(format!(
            "{key} already has a roadmap named \"{name}\". Pick another name."
        )),
        _ => None,
    }
}

/// The conflict banner: the version the form was read at and, when it could be read again, the one the roadmap is at.
fn conflict_text(seen: Option<i64>, current: Option<i64>) -> String {
    match (seen, current) {
        (Some(seen), Some(current)) => format!(
            "Conflict: someone changed this roadmap since you loaded it (you saw version {seen}, it is now version {current})."
        ),
        _ => "Conflict: someone changed this roadmap since you loaded it.".to_string(),
    }
}

/// A refused write as its status and banner. A roadmap that is gone is the project-not-found page; Unauthorized and a
/// failed call are the error page.
async fn refusal(
    portal: &Portal,
    session: &Session,
    tracker: &Tracker<'_>,
    project: &str,
    roadmap: &str,
    seen: Option<i64>,
    error: OpError,
) -> Result<(StatusCode, Banner), Box<Response>> {
    match &error {
        OpError::NotFound => {
            return Err(Box::new(project_not_found(
                portal,
                signed_in(portal, Some(session)).await,
            )))
        }
        OpError::Forbidden(_) => {
            return Ok((
                StatusCode::FORBIDDEN,
                Banner::err(format!(
                    "Forbidden: you need write access to {project} to change its roadmaps."
                )),
            ))
        }
        OpError::Conflict(_) => {
            let current = tracker
                .get_roadmap(project, roadmap)
                .await
                .ok()
                .map(|d| d.row.roadmap.version);
            return Ok((StatusCode::CONFLICT, Banner::err(conflict_text(seen, current))));
        }
        _ => {}
    }
    match crate::tracker_pages::banner_of(&error, "Changing roadmaps is unavailable right now. Try again later.") {
        Some(refused) => {
            tracing::warn!("roadmap write on {project:?} refused: {error}");
            Ok(refused)
        }
        None => Err(Box::new(failed(portal, Some(session), &BrowseError::from(error)).await)),
    }
}

async fn create(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<RoadmapForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("roadmap create refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    let name = form.name.trim().to_string();
    let values = FormValues {
        name: name.clone(),
        description: form.description.replace("\r\n", "\n"),
    };
    let rerun = |values: FormValues, name_error: Option<String>, refused: Option<(StatusCode, Banner)>| FormState {
        roadmap: None,
        version: None,
        values,
        name_error,
        refused,
    };
    if name.is_empty() {
        let state = rerun(values, Some("Enter a name.".to_string()), None);
        return render_form(&portal, &session, opened, state).await;
    }
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let key = opened.project.key.clone();
    let new = NewRoadmap {
        name: &values.name,
        description: &values.description,
        on_behalf_of: "",
        model: "",
    };
    let error = match tracker.create_roadmap(&key, &new).await {
        Ok(made) => {
            return Redirect::to(&format!("{}/roadmaps/{}", opened.view.href, encode_key(&made.id))).into_response()
        }
        Err(error) => error,
    };
    if let Some(message) = taken(&error, &key, &name) {
        let state = rerun(values, Some(message), None);
        return render_form(&portal, &session, opened, state).await;
    }
    let refused = match refusal(&portal, &session, &tracker, &key, "", None, error).await {
        Ok(refused) => refused,
        Err(answer) => return *answer,
    };
    let state = rerun(values, None, Some(refused));
    render_form(&portal, &session, opened, state).await
}

/// The roadmap `roadmap` as it is now, or the page a failed read answers.
async fn read_roadmap(
    portal: &Portal,
    session: &Session,
    tracker: &Tracker<'_>,
    project: &str,
    roadmap: &str,
) -> Result<RoadmapDetail, Box<Response>> {
    match tracker.get_roadmap(project, roadmap).await {
        Ok(detail) => Ok(detail),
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
    Path((id, roadmap)): Path<(String, String)>,
) -> Response {
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let current = match read_roadmap(&portal, &session, &tracker, &opened.project.key, &roadmap).await {
        Ok(current) => current,
        Err(answer) => return *answer,
    };
    let state = FormState {
        values: values_of(&current),
        version: Some(current.row.roadmap.version),
        roadmap: Some(&current),
        name_error: None,
        refused: None,
    };
    render_form_for(&portal, &session, opened, state, true).await
}

async fn edit(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, roadmap)): Path<(String, String)>,
    Form(form): Form<RoadmapForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("roadmap edit refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let key = opened.project.key.clone();
    let current = match read_roadmap(&portal, &session, &tracker, &key, &roadmap).await {
        Ok(current) => current,
        Err(answer) => return *answer,
    };
    let stored = &current.row.roadmap;
    let seen = form.expected_version.trim().parse::<i64>().ok();
    let name = form.name.trim().to_string();
    let values = FormValues {
        name: name.clone(),
        description: form.description.replace("\r\n", "\n"),
    };
    let rerun = |values: FormValues, name_error: Option<String>, refused: Option<(StatusCode, Banner)>| FormState {
        roadmap: Some(&current),
        version: seen,
        values,
        name_error,
        refused,
    };
    let Some(version) = seen else {
        let refused = (
            StatusCode::BAD_REQUEST,
            Banner::err("The form did not carry the roadmap version. Reload and try again."),
        );
        let state = rerun(values, None, Some(refused));
        return render_form(&portal, &session, opened, state).await;
    };
    if name.is_empty() {
        let state = rerun(values, Some("Enter a name.".to_string()), None);
        return render_form(&portal, &session, opened, state).await;
    }
    // Only what changed is sent; a description submitted empty after being set is cleared.
    let mut clear: Vec<String> = Vec::new();
    if values.description.is_empty() && !stored.description.is_empty() {
        clear.push("description".to_string());
    }
    let changed_name = if name != stored.name { name.as_str() } else { "" };
    let changed_description = if values.description != stored.description {
        values.description.as_str()
    } else {
        ""
    };
    let target = format!("{}/roadmaps/{}", opened.view.href, encode_key(&stored.id));
    if changed_name.is_empty() && changed_description.is_empty() && clear.is_empty() {
        return Redirect::to(&target).into_response();
    }
    let changes = RoadmapEdit {
        expected_version: version,
        name: changed_name,
        description: changed_description,
        clear: &clear,
        on_behalf_of: "",
        model: "",
    };
    let error = match tracker.edit_roadmap(&key, &roadmap, &changes).await {
        Ok(_) => return Redirect::to(&target).into_response(),
        Err(error) => error,
    };
    if let Some(message) = taken(&error, &key, &name) {
        let state = rerun(values, Some(message), None);
        return render_form(&portal, &session, opened, state).await;
    }
    let refused = match refusal(&portal, &session, &tracker, &key, &roadmap, seen, error).await {
        Ok(refused) => refused,
        Err(answer) => return *answer,
    };
    let state = rerun(values, None, Some(refused));
    render_form(&portal, &session, opened, state).await
}

// ---- archive, reopen, delete ----

#[derive(Clone, Copy)]
enum Change {
    Archive,
    Reopen,
    Delete,
}

async fn change(
    portal: Arc<Portal>,
    session: Arc<Session>,
    id: String,
    roadmap: String,
    form: RoadmapForm,
    how: Change,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("roadmap change refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let key = opened.project.key.clone();
    let seen = form.expected_version.trim().parse::<i64>().ok();
    let error = match seen {
        None => None,
        Some(version) => {
            let done = match how {
                Change::Archive => tracker
                    .set_roadmap_state(&key, &roadmap, version, "archived")
                    .await
                    .map(|_| ()),
                Change::Reopen => tracker
                    .set_roadmap_state(&key, &roadmap, version, "open")
                    .await
                    .map(|_| ()),
                Change::Delete => tracker.delete_roadmap(&key, &roadmap, version).await,
            };
            match done {
                Ok(()) => {
                    let target = match how {
                        Change::Delete => format!("{}/roadmap", opened.view.href),
                        _ => format!("{}/roadmaps/{}", opened.view.href, encode_key(&roadmap)),
                    };
                    return Redirect::to(&target).into_response();
                }
                Err(error) => Some(error),
            }
        }
    };
    // The write is refused: the edit form shows why, over the roadmap as it is now.
    let current = match read_roadmap(&portal, &session, &tracker, &key, &roadmap).await {
        Ok(current) => current,
        Err(answer) => return *answer,
    };
    let refused = match error {
        None => (
            StatusCode::BAD_REQUEST,
            Banner::err("The form did not carry the roadmap version. Reload and try again."),
        ),
        Some(error) => match refusal(&portal, &session, &tracker, &key, &roadmap, seen, error).await {
            Ok(refused) => refused,
            Err(answer) => return *answer,
        },
    };
    let state = FormState {
        values: values_of(&current),
        version: seen,
        roadmap: Some(&current),
        name_error: None,
        refused: Some(refused),
    };
    render_form(&portal, &session, opened, state).await
}

async fn archive(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, roadmap)): Path<(String, String)>,
    Form(form): Form<RoadmapForm>,
) -> Response {
    change(portal, session, id, roadmap, form, Change::Archive).await
}

async fn reopen(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, roadmap)): Path<(String, String)>,
    Form(form): Form<RoadmapForm>,
) -> Response {
    change(portal, session, id, roadmap, form, Change::Reopen).await
}

async fn delete(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, roadmap)): Path<(String, String)>,
    Form(form): Form<RoadmapForm>,
) -> Response {
    change(portal, session, id, roadmap, form, Change::Delete).await
}

#[cfg(test)]
#[path = "tracker_roadmap_forms_tests.rs"]
mod tests;
