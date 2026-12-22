//! The milestone form and writes: `GET /r/{id}/roadmap/new` and `.../{milestone}/edit`, and the signed-in POSTs that
//! create, edit, close, reopen and delete a milestone, each sent at the version the page showed. The form's Roadmap select
//! offers the open roadmaps, the milestone's own roadmap when archived, and "Not on a roadmap".

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, page, signed_in};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{Milestone, MilestoneEdit, NewMilestone};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::session::Session;
use crate::tracker_milestone_pages::{refusal, render_page, MilestoneForm, RoadmapLink};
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
    /// A roadmap id; empty for no roadmap.
    roadmap: String,
}

/// One option of the Roadmap select.
#[derive(Serialize)]
struct RoadmapOption {
    id: String,
    name: String,
    selected: bool,
}

/// `?roadmap=` of the new form: the roadmap the writer came from.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Preset {
    roadmap: String,
}

#[derive(Serialize)]
struct FormPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    roadmap_href: String,
    /// The roadmap the writer came from (the milestone's own on an edit), for the crumbs.
    crumb_roadmap: Option<RoadmapLink>,
    roadmaps: Vec<RoadmapOption>,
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
    /// The roadmap the form sent is archived or gone.
    roadmap_banner: Option<Banner>,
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
    /// The module refused the roadmap the form sent: archived, or gone.
    roadmap_gone: bool,
    /// The values are a POST's, so a roadmap they name that the select no longer offers is one the writer picked.
    submitted: bool,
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
    let (roadmaps, crumb_roadmap, gone) = match roadmap_choices(portal, session, &chrome, &form, hidden).await {
        Ok(choices) => choices,
        Err(answer) => return *answer,
    };
    // The roadmap's banner stands beside another refusal, which keeps its status.
    let refused_roadmap = gone.is_some();
    let base = format!("{}/roadmap", chrome.base);
    let (status, banner) = match form.refused {
        Some((status, banner)) => (status, Some(banner)),
        None => (
            if form.title_error.is_some() || refused_roadmap {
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
            crumb_roadmap.as_ref().map_or_else(|| base.clone(), |r| r.href.clone()),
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
        crumb_roadmap,
        roadmaps,
        mode,
        action,
        cancel_href,
        version: form.version,
        state_tone: if state == "closed" { "plain" } else { "info" },
        state,
        form: form.values,
        title_error: form.title_error,
        banner,
        roadmap_banner: gone,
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
        roadmap: m.roadmap.as_ref().map(|r| r.id.clone()).unwrap_or_default(),
    }
}

/// The Roadmap select: the open roadmaps, the milestone's own roadmap when it is archived (so an edit can keep it), and
/// "Not on a roadmap"; with the crumb's roadmap and, when the roadmap the form sent was refused or is no longer
/// offered, the banner saying so.
/// When the roadmaps cannot be read, a new milestone's form is not drawn (its page is the gateway-error page): the
/// preset roadmap would silently fall back to "Not on a roadmap" and the milestone could be saved off its roadmap. An
/// edit still draws, with the milestone's own roadmap as the choice that keeps it.
async fn roadmap_choices(
    portal: &Portal,
    session: &Session,
    chrome: &ProjectChrome,
    form: &FormState<'_>,
    hidden: bool,
) -> Result<(Vec<RoadmapOption>, Option<RoadmapLink>, Option<Banner>), Box<Response>> {
    // (id, name, open)
    let mut known: Vec<(String, String, bool)> = Vec::new();
    // Whether the list was read: only then does a missing option mean the roadmap is not offered.
    let mut read = false;
    if !hidden {
        let bearer = token(session).await;
        let tracker = portal.gateway.tracker(Some(&bearer));
        match tracker.list_roadmaps(&chrome.key).await {
            Ok(listed) => {
                read = true;
                known = listed
                    .roadmaps
                    .into_iter()
                    .map(|r| (r.roadmap.id, r.roadmap.name, r.roadmap.state == "open"))
                    .collect()
            }
            Err(error) if form.milestone.is_none() => {
                tracing::warn!("the roadmaps could not be read for the new milestone form: {error}");
                return Err(Box::new(failed(portal, Some(session), &BrowseError::from(error)).await));
            }
            Err(error) => tracing::warn!("the roadmaps could not be read for the milestone form: {error}"),
        }
    }
    let current = form.milestone.and_then(|m| m.roadmap.as_ref());
    let current_id = current.map(|r| r.id.as_str()).unwrap_or_default();
    let wanted = form.values.roadmap.as_str();
    let mut options: Vec<RoadmapOption> = known
        .iter()
        .filter(|(id, _, open)| *open || id == current_id)
        .map(|(id, name, open)| RoadmapOption {
            id: id.clone(),
            name: if *open {
                name.clone()
            } else {
                format!("{name} (archived)")
            },
            selected: false,
        })
        .collect();
    if let Some(r) = current {
        if !options.iter().any(|o| o.id == r.id) {
            options.push(RoadmapOption {
                id: r.id.clone(),
                name: r.name.clone(),
                selected: false,
            });
        }
    }
    let offered = options.iter().any(|o| o.id == wanted);
    let gone = form.roadmap_gone || (form.submitted && read && !offered);
    let banner = (gone && !wanted.is_empty()).then(|| {
        let name = known
            .iter()
            .find(|(id, ..)| id == wanted)
            .map_or(wanted, |(_, name, _)| name.as_str());
        Banner::err(format!(
            "The roadmap \"{name}\" is archived or no longer exists. Pick another roadmap or \"Not on a roadmap\"."
        ))
    });
    let chosen = if offered { wanted } else { current_id };
    for o in &mut options {
        o.selected = o.id == chosen;
    }
    options.push(RoadmapOption {
        id: String::new(),
        name: "Not on a roadmap".to_string(),
        selected: chosen.is_empty(),
    });
    let crumb_id = if form.milestone.is_some() { current_id } else { chosen };
    let crumb = (!crumb_id.is_empty()).then(|| RoadmapLink {
        name: known
            .iter()
            .find(|(id, ..)| id == crumb_id)
            .map(|(_, name, _)| name.clone())
            .or_else(|| current.filter(|r| r.id == crumb_id).map(|r| r.name.clone()))
            .unwrap_or_else(|| crumb_id.to_string()),
        href: format!("{}/roadmaps/{}", chrome.base, encode_key(crumb_id)),
    });
    Ok((options, crumb, banner))
}

/// Whether the module refused the roadmap a write named: archived (Invalid, by its reason) or unknown. The gateway
/// client keeps no reason for a 404 (`UNKNOWN_ROADMAP` shares it with a gone project or milestone), so a NotFound is
/// the roadmap's only when the project's roadmap list, read again, no longer has it; a list that cannot be read, or
/// still has the roadmap, leaves the NotFound to the form's own not-found handling.
async fn roadmap_refused(tracker: &Tracker<'_>, project: &str, error: &OpError, sent: &str) -> bool {
    if sent.is_empty() {
        return false;
    }
    match error {
        OpError::NotFound => tracker
            .list_roadmaps(project)
            .await
            .is_ok_and(|listed| !listed.roadmaps.iter().any(|r| r.roadmap.id == sent)),
        OpError::Invalid(reason) => reason.starts_with("roadmap") && reason.contains("archived"),
        _ => false,
    }
}

async fn new_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    params: Result<Query<Preset>, QueryRejection>,
) -> Response {
    let opened = match InRepository::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    let Preset { roadmap } = params.ok().map(|Query(p)| p).unwrap_or_default();
    let state = FormState {
        milestone: None,
        version: None,
        values: FormValues {
            title: String::new(),
            description: String::new(),
            due_date: String::new(),
            roadmap,
        },
        title_error: None,
        refused: None,
        roadmap_gone: false,
        submitted: false,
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
        Err(answer) => return *answer,
    };
    let title = form.title.trim().to_string();
    let values = FormValues {
        title: title.clone(),
        description: form.description.replace("\r\n", "\n"),
        due_date: form.due_date.trim().to_string(),
        roadmap: form.roadmap.trim().to_string(),
    };
    let rerun = |values: FormValues, title_error: Option<String>, refused: Option<(StatusCode, Banner)>, gone: bool| {
        FormState {
            milestone: None,
            version: None,
            values,
            title_error,
            refused,
            roadmap_gone: gone,
            submitted: true,
        }
    };
    if title.is_empty() {
        let state = rerun(values, Some("Enter a title.".to_string()), None, false);
        return render_form(&portal, &session, opened, state).await;
    }
    let bearer = token(&session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let key = opened.project.key.clone();
    let new = NewMilestone {
        title: &values.title,
        description: &values.description,
        due_date: &values.due_date,
        roadmap: (!values.roadmap.is_empty()).then_some(values.roadmap.as_str()),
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
        let state = rerun(values, Some(message), None, false);
        return render_form(&portal, &session, opened, state).await;
    }
    if roadmap_refused(&tracker, &key, &error, &values.roadmap).await {
        let state = rerun(values, None, None, true);
        return render_form(&portal, &session, opened, state).await;
    }
    let refused = match refusal(&portal, &session, &tracker, &key, "", None, error).await {
        Ok(refused) => refused,
        Err(answer) => return *answer,
    };
    let state = rerun(values, None, Some(refused), false);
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
        Err(answer) => return *answer,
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
        roadmap_gone: false,
        submitted: false,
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
        Err(answer) => return *answer,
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
        roadmap: form.roadmap.trim().to_string(),
    };
    let rerun = |values: FormValues, title_error: Option<String>, refused: Option<(StatusCode, Banner)>, gone: bool| {
        FormState {
            milestone: Some(&current),
            version: seen,
            values,
            title_error,
            refused,
            roadmap_gone: gone,
            submitted: true,
        }
    };
    let Some(version) = seen else {
        let refused = (
            StatusCode::BAD_REQUEST,
            Banner::err("The form did not carry the milestone version. Reload and try again."),
        );
        let state = rerun(values, None, Some(refused), false);
        return render_form(&portal, &session, opened, state).await;
    };
    if title.is_empty() {
        let state = rerun(values, Some("Enter a title.".to_string()), None, false);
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
    // The same roadmap is no change (an archived one stays); another one moves the milestone, none clears it.
    let on_roadmap = current.roadmap.as_ref().map(|r| r.id.as_str()).unwrap_or_default();
    let changed_roadmap = if values.roadmap != on_roadmap && !values.roadmap.is_empty() {
        Some(values.roadmap.as_str())
    } else {
        None
    };
    if values.roadmap.is_empty() && !on_roadmap.is_empty() {
        clear.push("roadmap".to_string());
    }
    let target = format!("{}/roadmap/{}", opened.view.href, encode_key(&current.id));
    if changed_title.is_empty()
        && changed_description.is_empty()
        && changed_due.is_empty()
        && changed_roadmap.is_none()
        && clear.is_empty()
    {
        return Redirect::to(&target).into_response();
    }
    let changes = MilestoneEdit {
        expected_version: version,
        title: changed_title,
        description: changed_description,
        due_date: changed_due,
        roadmap: changed_roadmap,
        clear: &clear,
        on_behalf_of: "",
        model: "",
    };
    let error = match tracker.edit_milestone(&key, &milestone, &changes).await {
        Ok(_) => return Redirect::to(&target).into_response(),
        Err(error) => error,
    };
    if let Some(message) = taken(&error, &key, &title) {
        let state = rerun(values, Some(message), None, false);
        return render_form(&portal, &session, opened, state).await;
    }
    if roadmap_refused(&tracker, &key, &error, changed_roadmap.unwrap_or_default()).await {
        let state = rerun(values, None, None, true);
        return render_form(&portal, &session, opened, state).await;
    }
    let refused = match refusal(&portal, &session, &tracker, &key, &milestone, seen, error).await {
        Ok(refused) => refused,
        Err(answer) => return *answer,
    };
    let state = rerun(values, None, Some(refused), false);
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
        Err(answer) => return *answer,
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
