//! The top-level tracker pages: `GET /tracker` (readable projects, signed-in or anonymous),
//! `GET`/`POST /tracker/new` (create project), `GET /tracker/my-agents` (active claims for the signed-in user),
//! and `POST /tracker/my-agents/release` (`tracker.unclaim`).

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, open_with_project, page, signed_in};
use crate::cursor_trail::{trail_of, trail_text};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{ItemSummary, Project, DEFAULT_PAGE_LIMIT};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::pages::{self, rfc3339_ms, RepoView};
use crate::pages_history::{clock, date};
use crate::session::Session;
use crate::tracker_item_detail::item_project_key;
use crate::views::User;
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 4] = [
    ("repo-tracker.html", include_str!("templates/repo-tracker.html")),
    ("tracker-projects.html", include_str!("templates/tracker-projects.html")),
    (
        "tracker-project-new.html",
        include_str!("templates/tracker-project-new.html"),
    ),
    (
        "tracker-my-agents.html",
        include_str!("templates/tracker-my-agents.html"),
    ),
];

/// Public tracker read routes, mounted unconditionally with `optional_session` + `anonymous_limiter`.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/tracker", get(projects))
}

/// Signed-in tracker routes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/tracker/new", get(new_project_page).post(create_project))
        .route("/tracker/my-agents", get(my_agents))
        .route("/tracker/my-agents/release", post(release_claim))
}

#[derive(Default, Deserialize)]
struct ListParams {
    cursor: Option<String>,
    trail: Option<String>,
    released: Option<String>,
}

#[derive(Serialize)]
struct ProjectsPage {
    title: &'static str,
    user: Option<User>,
    nav: &'static str,
    banner: Option<Banner>,
    rows: Vec<ProjectRow>,
    prev: Option<String>,
    next: Option<String>,
}

#[derive(Serialize)]
struct ProjectRow {
    key: String,
    href: String,
    name: String,
    description: String,
    public: bool,
    actions: Vec<String>,
}

impl ProjectRow {
    fn of(project: Project) -> Self {
        let href = format!("/t/{}", encode_key(&project.key));
        Self {
            key: project.key,
            href,
            name: project.name,
            description: project.description,
            public: project.public,
            actions: project.actions,
        }
    }
}

#[derive(Serialize)]
struct NewProjectPage {
    title: &'static str,
    user: Option<User>,
    nav: &'static str,
    key: String,
    name: String,
    description: String,
    public: bool,
    banner: Option<Banner>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewProjectForm {
    csrf: Option<String>,
    key: String,
    name: String,
    description: String,
    visibility: String,
}

#[derive(Serialize)]
struct MyAgentsPage {
    title: &'static str,
    user: Option<User>,
    nav: &'static str,
    released: Option<String>,
    banner: Option<Banner>,
    rows: Vec<ClaimRow>,
    prev: Option<String>,
    next: Option<String>,
    back: String,
}

#[derive(Serialize)]
struct ClaimRow {
    key: String,
    title: String,
    project_key: String,
    project_href: String,
    item_href: String,
    claim_model: String,
    claimed_by: String,
    claimed_for: String,
    expires_at: String,
    expires_in: String,
    expiring_soon: bool,
    lapsed: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ReleaseForm {
    csrf: Option<String>,
    key: String,
    back: String,
}

pub(crate) fn encode_key(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

pub(crate) fn valid_project_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether the caller holds `action` on `project`: never for a signed-out caller. The one rule behind the project
/// role, the admin-only tab links ([`RepoView::link_project`]) and the chrome's flags.
pub(crate) fn project_grants(project: &Project, signed_in: bool, action: &str) -> bool {
    signed_in && project.actions.iter().any(|a| a == action)
}

/// Shared project header and tab links rendered by the layout the tracker page extends (`layout`).
#[derive(Serialize)]
pub(crate) struct ProjectChrome {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) public: bool,
    pub(crate) role: Option<&'static str>,
    pub(crate) role_tone: &'static str,
    pub(crate) can_write: bool,
    pub(crate) can_admin: bool,
    /// The link base of the project's own pages: `/t/{key}`, or `/r/{id}` under its repository.
    pub(crate) base: String,
    pub(crate) href: String,
    pub(crate) docs_href: String,
    pub(crate) new_item_href: String,
    pub(crate) settings_href: String,
    /// The breadcrumb naming the item list: `Items` under `/t/{key}`, `Issues` under the repository.
    pub(crate) crumb: &'static str,
    pub(crate) repo_href: Option<String>,
    /// The template the tracker page extends: `tracker-project.html`, or `repo-tracker.html` under the repository.
    pub(crate) layout: &'static str,
    /// The repository head and tabs `repo-tracker.html` draws; none under `/t/{key}`.
    pub(crate) repo: Option<RepoView>,
}

impl ProjectChrome {
    /// The chrome of the project's pages under `/t/{key}`.
    pub(crate) fn of(project: &Project, signed_in: bool) -> Self {
        let base = project_base(&project.key, None);
        let links = [
            base.clone(),
            format!("{base}/docs"),
            format!("{base}/items/new"),
            format!("{base}/settings"),
        ];
        Self::at(project, signed_in, base, links, "Items", "tracker-project.html", None)
    }

    /// The chrome of the project's pages under its repository `repo` (`/r/{id}`).
    pub(crate) fn in_repository(project: &Project, signed_in: bool, repo: RepoView) -> Self {
        let base = repo.href.clone();
        let links = [
            format!("{base}/issues"),
            format!("{base}/docs"),
            format!("{base}/issues/new"),
            repo.tracker_settings_href(),
        ];
        Self::at(
            project,
            signed_in,
            base,
            links,
            "Issues",
            "repo-tracker.html",
            Some(repo),
        )
    }

    /// The chrome of the project's pages under `/t/{key}`, or under its repository when `repo` is given.
    pub(crate) fn placed(project: &Project, signed_in: bool, repo: Option<RepoView>) -> Self {
        match repo {
            Some(repo) => Self::in_repository(project, signed_in, repo),
            None => Self::of(project, signed_in),
        }
    }

    /// The link to item `item_key` ([`item_link`]).
    pub(crate) fn item_href(&self, item_key: &str) -> String {
        item_link(&self.key, self.repo.as_ref().map(|repo| repo.href.as_str()), item_key)
    }

    fn at(
        project: &Project,
        signed_in: bool,
        base: String,
        [href, docs_href, new_item_href, settings_href]: [String; 4],
        crumb: &'static str,
        layout: &'static str,
        repo: Option<RepoView>,
    ) -> Self {
        let has = |action: &str| project_grants(project, signed_in, action);
        let (role, role_tone) = if has("admin") {
            (Some("admin"), "ok")
        } else if has("decide") {
            (Some("decide"), "accent")
        } else if has("write") {
            (Some("write"), "accent")
        } else if has("read") {
            (Some("read"), "plain")
        } else {
            (None, "plain")
        };
        // The repository's id reaches a page only through a repository the viewer opened: `/t/{key}` pages, which
        // read no repository, carry none (decision 5).
        let repo_href = repo.as_ref().map(|repo| repo.href.clone());
        Self {
            key: project.key.clone(),
            name: project.name.clone(),
            description: project.description.clone(),
            public: project.public,
            role,
            role_tone,
            can_write: has("write"),
            can_admin: has("admin"),
            base,
            href,
            docs_href,
            new_item_href,
            settings_href,
            crumb,
            repo_href,
            layout,
            repo,
        }
    }
}

/// The link to item `item_key` from a page of project `key`: `{repo_href}/issues/{n}` for the project's own item when
/// the page is drawn under its repository `repo_href`, `/t/{key}/i/{item}` for its own item elsewhere, and
/// `/t/{other}/i/{item}` for another project's item (decision 5 of the tracker-repo-project plan).
/// A malformed `item_key` (no `{KEY}-{n}`) never takes the repository form: it links `/t/{key}/i/{item}`, encoded.
pub(crate) fn item_link(key: &str, repo_href: Option<&str>, item_key: &str) -> String {
    match (item_project_key(item_key), repo_href) {
        (Some(owner), Some(repo_href)) if owner == key => {
            format!("{repo_href}/issues/{}", &item_key[owner.len() + 1..])
        }
        (owner, _) => format!("/t/{}/i/{}", encode_key(owner.unwrap_or(key)), encode_key(item_key)),
    }
}

/// The link base of project `key`'s pages: `repo_href` (`/r/{id}`) under its repository, else `/t/{key}`.
pub(crate) fn project_base(key: &str, repo_href: Option<&str>) -> String {
    match repo_href {
        Some(repo_href) => repo_href.to_string(),
        None => format!("/t/{}", encode_key(key)),
    }
}

/// A project page drawn under its repository: the repository's head and tabs, and the project read when the
/// repository opened ([`open_with_project`]), which the page then does not read again.
pub(crate) struct InRepository {
    pub(crate) view: RepoView,
    pub(crate) project: Project,
}

impl InRepository {
    /// Opens repository `id` with its project for a `/r/{id}` tracker page, or the page its failure answers
    /// ([`crate::browse_pages::TrackerOpening::answer`]).
    pub(crate) async fn open(portal: &Portal, session: Option<&Session>, id: &str) -> Result<Self, Box<Response>> {
        match open_with_project(portal, session, id).await {
            Ok((opened, project)) => Ok(Self {
                view: opened.view(portal),
                project,
            }),
            Err(opening) => Err(Box::new(opening.answer(portal, session).await)),
        }
    }
}

/// Splits where a project page is drawn into the project already read (under the repository) and the repository
/// view; both none under `/t/{key}`.
pub(crate) fn split_place(repo: Option<InRepository>) -> (Option<Project>, Option<RepoView>) {
    match repo {
        Some(InRepository { view, project }) => (Some(project), Some(view)),
        None => (None, None),
    }
}

/// Project `key`: the one `known` already holds, else `tracker.get`.
pub(crate) async fn known_or_read(
    tracker: &Tracker<'_>,
    key: &str,
    known: Option<Project>,
) -> Result<Project, OpError> {
    match known {
        Some(project) => Ok(project),
        None => tracker.get_project(key).await,
    }
}

pub(crate) fn state_tone(state: &str) -> &'static str {
    match state {
        "in-progress" => "accent",
        "open" => "info",
        "needs-decision" | "needs-check" => "warn",
        "blocked" => "err",
        "done" => "ok",
        _ => "plain",
    }
}

pub(crate) fn project_not_found(portal: &Portal, user: Option<User>) -> Response {
    let mut response = page(portal, "state.html", &pages::tracker_not_found(user));
    if response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::NOT_FOUND;
    }
    response
}

fn page_href(base: &str, cursor: &str, trail: &[String]) -> String {
    if cursor.is_empty() && trail.is_empty() {
        return base.to_string();
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
    }
    if !trail.is_empty() {
        query.append_pair("trail", &trail_text(trail));
    }
    format!("{base}?{}", query.finish())
}

fn pager(base: &str, cursor: &str, trail: &[String], next_cursor: &str) -> (Option<String>, Option<String>) {
    let prev = (!cursor.is_empty()).then(|| match trail.split_last() {
        Some((last, before)) => page_href(base, last, before),
        None => base.to_string(),
    });
    let next = (!next_cursor.is_empty()).then(|| {
        let mut after = trail.to_vec();
        if !cursor.is_empty() {
            after.push(cursor.to_string());
        }
        page_href(base, next_cursor, &after)
    });
    (prev, next)
}

pub(crate) fn banner_of(error: &OpError, fallback_unavailable: &str) -> Option<(StatusCode, Banner)> {
    let or_else = |text: &str, default: &str| {
        if text.is_empty() {
            default.to_string()
        } else {
            text.to_string()
        }
    };
    Some(match error {
        OpError::Invalid(reason) => (
            StatusCode::BAD_REQUEST,
            Banner::err(or_else(reason, "The request was invalid.")),
        ),
        OpError::Forbidden(reason) => (
            StatusCode::FORBIDDEN,
            Banner::err(or_else(reason, "You are not allowed to do that.")),
        ),
        OpError::Conflict(reason) => (
            StatusCode::CONFLICT,
            Banner::err(or_else(reason, "The state changed; reload and try again.")),
        ),
        OpError::NotFound => (StatusCode::NOT_FOUND, Banner::err("Not found.")),
        OpError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, Banner::err(fallback_unavailable)),
        OpError::Unauthorized | OpError::Failed(_) => return None,
    })
}

async fn projects(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
    let ListParams { cursor, trail, .. } = params.ok().map(|Query(p)| p).unwrap_or_default();
    let cursor = cursor.unwrap_or_default();
    let trail = trail_of(trail.as_deref().unwrap_or_default());
    let bearer = match session.as_deref() {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let (listed, user) = tokio::join!(
        tracker.list_projects(&cursor, DEFAULT_PAGE_LIMIT),
        signed_in(&portal, session.as_deref()),
    );
    match listed {
        Ok(listed) => {
            let (prev, next) = pager("/tracker", &cursor, &trail, &listed.next);
            let model = ProjectsPage {
                title: "Projects",
                user,
                nav: "tracker",
                banner: None,
                rows: listed.projects.into_iter().map(ProjectRow::of).collect(),
                prev,
                next,
            };
            page(&portal, "tracker-projects.html", &model)
        }
        Err(OpError::Invalid(reason)) => {
            let model = ProjectsPage {
                title: "Projects",
                user,
                nav: "tracker",
                banner: Some(Banner::err(reason)),
                rows: Vec::new(),
                prev: None,
                next: None,
            };
            let mut response = page(&portal, "tracker-projects.html", &model);
            if response.status() == StatusCode::OK {
                *response.status_mut() = StatusCode::BAD_REQUEST;
            }
            response
        }
        Err(error) => failed(&portal, session.as_deref(), &BrowseError::from(error)).await,
    }
}

async fn new_project_page(State(portal): State<Arc<Portal>>, Extension(session): Extension<Arc<Session>>) -> Response {
    let model = NewProjectPage {
        title: "New project",
        user: signed_in(&portal, Some(&session)).await,
        nav: "tracker",
        key: String::new(),
        name: String::new(),
        description: String::new(),
        public: false,
        banner: None,
    };
    page(&portal, "tracker-project-new.html", &model)
}

async fn create_project(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<NewProjectForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker create project refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let public = form.visibility == "public";
    let bearer = token(&session).await;
    let error = match portal
        .gateway
        .tracker(Some(&bearer))
        .create_project(&form.key, &form.name, &form.description, public, "")
        .await
    {
        Ok(created) if valid_project_key(&created.key) => {
            return Redirect::to(&format!("/t/{}", created.key)).into_response();
        }
        Ok(created) => {
            let error = BrowseError::Failed(format!("tracker.create answered invalid key {:?}", created.key));
            return failed(&portal, Some(&session), &error).await;
        }
        Err(error) => error,
    };
    let Some((status, banner)) = banner_of(&error, "Project creation is unavailable right now. Try again later.")
    else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    tracing::warn!("tracker create project refused: {error}");
    let model = NewProjectPage {
        title: "New project",
        user: signed_in(&portal, Some(&session)).await,
        nav: "tracker",
        key: form.key,
        name: form.name,
        description: form.description,
        public,
        banner: Some(banner),
    };
    let mut response = page(&portal, "tracker-project-new.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

fn claim_row(item: ItemSummary, now: u64) -> ClaimRow {
    let key = item.key;
    let project_key = key.split_once('-').map_or(String::new(), |(p, _)| p.to_string());
    let (project_href, item_href) = if project_key.is_empty() {
        (String::new(), "/tracker".to_string())
    } else {
        (
            format!("/t/{}", encode_key(&project_key)),
            format!("/t/{}/i/{}", encode_key(&project_key), encode_key(&key)),
        )
    };
    let raw_exp = item.claim_expires_at.unwrap_or_default();
    let (expires_at, expires_in, expiring_soon, lapsed) = match rfc3339_ms(&raw_exp) {
        Some(exp_ms) => {
            let formatted = format!("{} {} UTC", date(exp_ms), clock(exp_ms));
            if exp_ms <= now {
                (formatted, String::new(), false, true)
            } else {
                let secs = (exp_ms - now) / 1000;
                let rel = match secs {
                    0..=59 => "in < 1 min".to_string(),
                    60..=3599 => format!("in {} min", secs / 60),
                    3600..=86_399 => format!("in {} h {} min", secs / 3600, (secs % 3600) / 60),
                    _ => format!("in {} d", secs / 86_400),
                };
                (formatted, rel, secs <= 15 * 60, false)
            }
        }
        None => (raw_exp, String::new(), false, false),
    };
    ClaimRow {
        key,
        title: item.title.unwrap_or_default(),
        project_key,
        project_href,
        item_href,
        claim_model: item.claim_model.unwrap_or_default(),
        claimed_by: item.claimed_by.unwrap_or_default(),
        claimed_for: item.claimed_for.unwrap_or_default(),
        expires_at,
        expires_in,
        expiring_soon,
        lapsed,
    }
}

fn released_key(released: Option<&str>) -> Option<String> {
    released
        .filter(|k| !k.is_empty() && k.len() <= 32 && k.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_string)
}

fn back_params(back: &str) -> (String, Vec<String>) {
    let Some(query) = back.strip_prefix("/tracker/my-agents?") else {
        return (String::new(), Vec::new());
    };
    let mut cursor = String::new();
    let mut trail = Vec::new();
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "cursor" => cursor = v.into_owned(),
            "trail" => trail = trail_of(&v),
            _ => {}
        }
    }
    (cursor, trail)
}

fn release_redirect(back: &str, key: &str) -> String {
    let (cursor, trail) = if back == "/tracker/my-agents"
        || (back.starts_with("/tracker/my-agents?") && back.bytes().all(|b| b.is_ascii_graphic()))
    {
        back_params(back)
    } else {
        (String::new(), Vec::new())
    };
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    if !cursor.is_empty() {
        query.append_pair("cursor", &cursor);
    }
    if !trail.is_empty() {
        query.append_pair("trail", &trail_text(&trail));
    }
    query.append_pair("released", key);
    format!("/tracker/my-agents?{}", query.finish())
}

async fn render_my_agents(
    portal: &Portal,
    session: &Session,
    cursor: &str,
    trail: &[String],
    released: Option<String>,
    banner: Option<Banner>,
    status: StatusCode,
) -> Response {
    let bearer = token(session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let (listed, user) = tokio::join!(
        tracker.my_claims(cursor, DEFAULT_PAGE_LIMIT),
        signed_in(portal, Some(session)),
    );
    match listed {
        Ok(listed) => {
            let now = now_ms();
            let (prev, next) = pager("/tracker/my-agents", cursor, trail, &listed.next);
            let model = MyAgentsPage {
                title: "My active agents",
                user,
                nav: "my-active-agents",
                released,
                banner,
                rows: listed.items.into_iter().map(|item| claim_row(item, now)).collect(),
                prev,
                next,
                back: page_href("/tracker/my-agents", cursor, trail),
            };
            let mut response = page(portal, "tracker-my-agents.html", &model);
            if response.status() == StatusCode::OK {
                *response.status_mut() = status;
            }
            response
        }
        Err(OpError::Invalid(reason)) => {
            let model = MyAgentsPage {
                title: "My active agents",
                user,
                nav: "my-active-agents",
                released: None,
                banner: Some(banner.unwrap_or_else(|| Banner::err(reason))),
                rows: Vec::new(),
                prev: None,
                next: None,
                back: "/tracker/my-agents".to_string(),
            };
            let mut response = page(portal, "tracker-my-agents.html", &model);
            if response.status() == StatusCode::OK {
                *response.status_mut() = if status == StatusCode::OK {
                    StatusCode::BAD_REQUEST
                } else {
                    status
                };
            }
            response
        }
        Err(error) => failed(portal, Some(session), &BrowseError::from(error)).await,
    }
}

async fn my_agents(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
    let ListParams {
        cursor,
        trail,
        released,
    } = params.ok().map(|Query(p)| p).unwrap_or_default();
    let cursor = cursor.unwrap_or_default();
    let trail = trail_of(trail.as_deref().unwrap_or_default());
    let released = released_key(released.as_deref());
    render_my_agents(&portal, &session, &cursor, &trail, released, None, StatusCode::OK).await
}

async fn release_claim(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<ReleaseForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker release claim refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let bearer = token(&session).await;
    let error = match portal.gateway.tracker(Some(&bearer)).unclaim(&form.key, "").await {
        Ok(_) => return Redirect::to(&release_redirect(&form.back, &form.key)).into_response(),
        Err(error) => error,
    };
    let (status, banner) = match banner_of(&error, "Releasing the claim is unavailable right now. Try again later.") {
        Some((StatusCode::NOT_FOUND, _)) => (
            StatusCode::NOT_FOUND,
            Banner::err("That item was not found or you may not read it."),
        ),
        Some(other) => other,
        None => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
    };
    tracing::warn!("tracker release claim on {:?} refused: {error}", form.key);
    let (cursor, trail) = back_params(&form.back);
    render_my_agents(&portal, &session, &cursor, &trail, None, Some(banner), status).await
}

#[cfg(test)]
#[path = "tracker_chrome_tests.rs"]
mod chrome_tests;
#[cfg(test)]
#[path = "tracker_pages_tests.rs"]
mod tests;
