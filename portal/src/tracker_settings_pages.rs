//! Tracker project settings (`GET /t/{key}/settings`, or `GET /r/{id}/settings/tracker` under the project's
//! repository) and signed-in admin mutations:
//! visibility (`tracker.setVisibility`), linked Lore repository (`tracker.setRepository`),
//! members (`tracker.addMember`, `tracker.changeMember`, `tracker.removeMember`),
//! areas (`tracker.addArea`, `tracker.renameArea`, `tracker.archiveArea`), and delete (`tracker.delete`).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, page, signed_in, COUNT_BUDGET};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{Areas, Members};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::read_budget;
use crate::repository_names::readable;
use crate::session::Session;
use crate::tracker_pages::{
    banner_of, known_or_read, project_base, project_not_found, split_place, valid_project_key, InRepository, ProjectChrome,
};
use crate::views::User;
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 1] =
    [("tracker-project-settings.html", include_str!("templates/tracker-project-settings.html"))];

/// Signed-in tracker project settings routes, mounted behind `require_session`: under `/t/{key}/settings` and under
/// the project's repository at `/r/{id}/settings/tracker`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    let mut router = Router::new();
    for base in ["/t/{key}/settings", "/r/{id}/settings/tracker"] {
        router = router
            .route(base, get(settings))
            .route(&format!("{base}/visibility"), post(set_visibility))
            .route(&format!("{base}/repository"), post(set_repository))
            .route(&format!("{base}/members"), post(add_member))
            .route(&format!("{base}/members/change"), post(change_member))
            .route(&format!("{base}/members/remove"), post(remove_member))
            .route(&format!("{base}/areas"), post(add_area))
            .route(&format!("{base}/areas/rename"), post(rename_area))
            .route(&format!("{base}/areas/archive"), post(archive_area))
            .route(&format!("{base}/delete"), post(delete));
    }
    router
}

/// The path of a settings page: `/t/{key}/settings`, or `/r/{id}/settings/tracker` under the project's repository.
#[derive(Default, Deserialize)]
#[serde(default)]
struct SettingsPath {
    key: Option<String>,
    id: Option<String>,
}

/// A settings page's project key and, under the repository, the repository with its project.
struct SettingsAt {
    key: String,
    repo: Option<InRepository>,
}

impl SettingsAt {
    /// Resolves `path`: under `/r/{id}` the repository opens with its project ([`InRepository::open`]). Answers the
    /// page a failure shows.
    async fn find(portal: &Portal, session: &Session, path: &SettingsPath) -> Result<Self, Response> {
        match path {
            SettingsPath { key: Some(key), .. } if valid_project_key(key) => Ok(Self { key: key.clone(), repo: None }),
            SettingsPath { id: Some(id), .. } => {
                let repo = InRepository::open(portal, Some(session), id).await?;
                Ok(Self { key: repo.project.key.clone(), repo: Some(repo) })
            }
            _ => Err(project_not_found(portal, signed_in(portal, Some(session)).await)),
        }
    }

    /// Where the page's forms go back to: `/t/{key}/settings` or `/r/{id}/settings/tracker`.
    fn settings_href(&self) -> String {
        match &self.repo {
            Some(repo) => format!("{}/settings/tracker", repo.view.href),
            None => format!("{}/settings", project_base(&self.key, None)),
        }
    }
}

#[derive(Serialize)]
struct SettingsPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    members: Vec<MemberRow>,
    grantable: Vec<String>,
    member_banner: Option<Banner>,
    add_banner: Option<Banner>,
    add_handle: String,
    add_role: String,
    areas: Vec<AreaRow>,
    active_areas: usize,
    area_banner: Option<Banner>,
    add_area_name: String,
    public: bool,
    vis_selected_public: bool,
    visibility_banner: Option<Banner>,
    linked_repo: Option<LinkedRepo>,
    shown_repository: String,
    repo_input: String,
    repo_choices: Vec<RepoChoice>,
    repository_banner: Option<Banner>,
    delete_banner: Option<Banner>,
    confirm_key: String,
}

#[derive(Serialize)]
struct MemberRow {
    user: String,
    handle: String,
    role: String,
    badge: &'static str,
    you: bool,
    changeable: bool,
    choices: Vec<String>,
}

#[derive(Serialize)]
struct AreaRow {
    id: String,
    name: String,
    archived: bool,
    draft_name: String,
}

#[derive(Serialize)]
struct LinkedRepo {
    id: String,
    label: String,
    href: String,
}

#[derive(Serialize)]
struct RepoChoice {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct ForbiddenPage {
    title: &'static str,
    user: Option<User>,
    kind: &'static str,
    heading: &'static str,
    detail: &'static str,
    failure: Option<()>,
    sign_in: bool,
    lock: bool,
    retry: Option<()>,
    default_branch: Option<()>,
}

#[derive(Default)]
struct KeptForms {
    member_banner: Option<Banner>,
    add_banner: Option<Banner>,
    add_handle: String,
    add_role: String,
    area_banner: Option<Banner>,
    add_area_name: String,
    rename_area: Option<(String, String)>,
    visibility_banner: Option<Banner>,
    vis_selected_public: Option<bool>,
    repository_banner: Option<Banner>,
    repo_input: Option<String>,
    delete_banner: Option<Banner>,
    confirm_key: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct VisibilityForm {
    csrf: Option<String>,
    visibility: String,
    shown_public: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RepositoryForm {
    csrf: Option<String>,
    repository: String,
    shown_repository: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AddMemberForm {
    csrf: Option<String>,
    handle: String,
    role: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct MemberForm {
    csrf: Option<String>,
    user: String,
    role: String,
    shown_role: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AddAreaForm {
    csrf: Option<String>,
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RenameAreaForm {
    csrf: Option<String>,
    area: String,
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ArchiveAreaForm {
    csrf: Option<String>,
    area: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DeleteForm {
    csrf: Option<String>,
    confirm_key: String,
}

fn forbidden_page(portal: &Portal, user: Option<User>) -> Response {
    let model = ForbiddenPage {
        title: "Forbidden",
        user,
        kind: "denied",
        heading: "Forbidden",
        detail: "You need the admin action on this project to view or change its settings.",
        failure: None,
        sign_in: false,
        lock: false,
        retry: None,
        default_branch: None,
    };
    let mut response = page(portal, "state.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::FORBIDDEN;
    }
    response
}

fn role_badge(role: &str) -> &'static str {
    match role {
        "creator" | "admin" => "ok",
        "maintainer" => "accent",
        _ => "plain",
    }
}

fn member_rows(members: &Members, user_id: &str) -> Vec<MemberRow> {
    members
        .members
        .iter()
        .map(|member| MemberRow {
            user: member.user.clone(),
            handle: member.handle.clone(),
            role: member.role.clone(),
            badge: role_badge(&member.role),
            you: member.user == user_id,
            changeable: members.grantable.contains(&member.role),
            choices: members.grantable.clone(),
        })
        .collect()
}

fn area_rows(areas: &Areas, rename: Option<&(String, String)>) -> (Vec<AreaRow>, usize) {
    let active_areas = areas.areas.iter().filter(|a| !a.archived).count();
    let rows = areas
        .areas
        .iter()
        .map(|a| {
            let draft_name = rename
                .filter(|(id, _)| id == &a.id)
                .map_or_else(String::new, |(_, name)| name.clone());
            AreaRow {
                id: a.id.clone(),
                name: a.name.clone(),
                archived: a.archived,
                draft_name,
            }
        })
        .collect();
    (rows, active_areas)
}

async fn read_areas(tracker: &Tracker<'_>, project: &str) -> Areas {
    read_budget::within(COUNT_BUDGET, "the project's areas", async {
        match tracker.areas(project).await {
            Ok(areas) => Ok(Some(areas)),
            Err(OpError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    })
    .await
    .flatten()
    .unwrap_or_default()
}

async fn read_repo_names(portal: &Portal, bearer: &str) -> HashMap<String, String> {
    let read = portal.gateway.repository_names(bearer).await;
    let (names, _) = readable(read, "the project settings page");
    names.by_id
}

async fn render_settings(
    portal: &Portal,
    session: &Session,
    at: SettingsAt,
    forms: KeptForms,
    status: StatusCode,
) -> Response {
    let SettingsAt { key, repo } = at;
    let key = key.as_str();
    let (known, repo_view) = split_place(repo);
    let bearer = token(session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let (project, members, areas, repo_names, user) = tokio::join!(
        known_or_read(&tracker, key, known),
        tracker.members(key),
        read_areas(&tracker, key),
        read_repo_names(portal, &bearer),
        signed_in(portal, Some(session)),
    );
    let project = match project {
        Ok(project) if valid_project_key(&project.key) => project,
        Ok(project) => {
            let error = BrowseError::Failed(format!("tracker.get answered invalid key {:?}", project.key));
            return failed(portal, Some(session), &error).await;
        }
        Err(OpError::NotFound) => return project_not_found(portal, user),
        Err(error) => return failed(portal, Some(session), &BrowseError::from(error)).await,
    };
    if !project.actions.iter().any(|a| a == "admin") {
        return forbidden_page(portal, user);
    }
    let members = match members {
        Ok(members) => members,
        Err(OpError::NotFound) => return project_not_found(portal, user),
        Err(OpError::Forbidden(_)) => return forbidden_page(portal, user),
        Err(error) => return failed(portal, Some(session), &BrowseError::from(error)).await,
    };
    let chrome = ProjectChrome::placed(&project, true, repo_view);
    let add_role = if !forms.add_role.is_empty() {
        forms.add_role
    } else if members.grantable.iter().any(|r| r == "contributor") {
        "contributor".to_string()
    } else {
        members.grantable.first().cloned().unwrap_or_default()
    };
    let (area_rows, active_areas) = area_rows(&areas, forms.rename_area.as_ref());
    let linked_repo = (!project.repository.is_empty() && RepositoryId::parse(&project.repository).is_some()).then(|| {
        let label = repo_names
            .get(&project.repository)
            .cloned()
            .unwrap_or_else(|| project.repository.clone());
        LinkedRepo {
            href: format!("/r/{}", project.repository),
            id: project.repository.clone(),
            label,
        }
    });
    let mut repo_choices: Vec<RepoChoice> = repo_names
        .into_iter()
        .map(|(id, name)| RepoChoice { id, name })
        .collect();
    repo_choices.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    let repo_input = forms.repo_input.unwrap_or_else(|| project.repository.clone());
    let vis_selected_public = forms.vis_selected_public.unwrap_or(project.public);
    let model = SettingsPage {
        title: format!("{} settings", chrome.key),
        user,
        nav: "tracker",
        tab: "settings",
        project: chrome,
        members: member_rows(&members, &session.user_id),
        grantable: members.grantable,
        member_banner: forms.member_banner,
        add_banner: forms.add_banner,
        add_handle: forms.add_handle,
        add_role,
        areas: area_rows,
        active_areas,
        area_banner: forms.area_banner,
        add_area_name: forms.add_area_name,
        public: project.public,
        vis_selected_public,
        visibility_banner: forms.visibility_banner,
        linked_repo,
        shown_repository: project.repository,
        repo_input,
        repo_choices,
        repository_banner: forms.repository_banner,
        delete_banner: forms.delete_banner,
        confirm_key: forms.confirm_key,
    };
    let mut response = page(portal, "tracker-project-settings.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn settings(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
) -> Response {
    match SettingsAt::find(&portal, &session, &path).await {
        Ok(at) => render_settings(&portal, &session, at, KeptForms::default(), StatusCode::OK).await,
        Err(response) => response,
    }
}

/// The settings page a POST came from, once its CSRF token is the session's; `Err` is the answer.
async fn check_post(
    portal: &Portal,
    session: &Session,
    csrf: Option<&str>,
    path: &SettingsPath,
    what: &str,
) -> Result<SettingsAt, Response> {
    if !csrf_ok(session, csrf) {
        tracing::warn!("tracker {what} refused: the form does not carry the session's CSRF token");
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    SettingsAt::find(portal, session, path).await
}

#[allow(clippy::too_many_arguments)]
async fn refuse_or_fail(
    portal: &Portal,
    session: &Session,
    at: SettingsAt,
    what: &str,
    error: OpError,
    unavailable_msg: &str,
    area_not_found: bool,
    build_forms: impl FnOnce(Banner) -> KeptForms,
) -> Response {
    let Some((status, mut banner)) = banner_of(&error, unavailable_msg) else {
        return failed(portal, Some(session), &BrowseError::from(error)).await;
    };
    if status == StatusCode::NOT_FOUND {
        if !area_not_found {
            return project_not_found(portal, signed_in(portal, Some(session)).await);
        }
        banner = Banner::err("That area was not found.");
    }
    tracing::warn!("tracker {what} on {:?} refused: {error}", at.key);
    render_settings(portal, session, at, build_forms(banner), status).await
}

async fn set_visibility(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<VisibilityForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "set visibility").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let public = match form.visibility.as_str() {
        "public" => true,
        "private" => false,
        _ => {
            let forms = KeptForms {
                visibility_banner: Some(Banner::err("Choose Public or Private.")),
                ..KeptForms::default()
            };
            return render_settings(&portal, &session, at, forms, StatusCode::BAD_REQUEST).await;
        }
    };
    let Some(shown_public) = form.shown_public else {
        let forms = KeptForms {
            visibility_banner: Some(Banner::err("Missing shown visibility; reload and try again.")),
            vis_selected_public: Some(public),
            ..KeptForms::default()
        };
        return render_settings(&portal, &session, at, forms, StatusCode::BAD_REQUEST).await;
    };
    let bearer = token(&session).await;
    match portal.gateway.tracker(Some(&bearer)).set_visibility(&key, public, shown_public).await {
        Ok(()) => Redirect::to(&at.settings_href()).into_response(),
        Err(error) => {
            refuse_or_fail(
                &portal,
                &session,
                at,
                "set visibility",
                error,
                "Updating project visibility is unavailable right now. Try again later.",
                false,
                |banner| KeptForms {
                    visibility_banner: Some(banner),
                    vis_selected_public: Some(public),
                    ..KeptForms::default()
                },
            )
            .await
        }
    }
}

async fn set_repository(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<RepositoryForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "set repository").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    match portal
        .gateway
        .tracker(Some(&bearer))
        .set_repository(&key, form.repository.trim(), form.shown_repository.trim())
        .await
    {
        Ok(()) => Redirect::to(&at.settings_href()).into_response(),
        Err(error) => {
            let repo_input = form.repository;
            refuse_or_fail(
                &portal,
                &session,
                at,
                "set repository",
                error,
                "Updating the linked repository is unavailable right now. Try again later.",
                false,
                |banner| KeptForms {
                    repository_banner: Some(banner),
                    repo_input: Some(repo_input),
                    ..KeptForms::default()
                },
            )
            .await
        }
    }
}

async fn add_member(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<AddMemberForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "add member").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    match portal
        .gateway
        .tracker(Some(&bearer))
        .add_member(&key, form.handle.trim(), form.role.trim())
        .await
    {
        Ok(_) => Redirect::to(&at.settings_href()).into_response(),
        Err(error) => {
            let add_handle = form.handle;
            let add_role = form.role;
            refuse_or_fail(
                &portal,
                &session,
                at,
                "add member",
                error,
                "Adding members is unavailable right now. Try again later.",
                false,
                |banner| KeptForms {
                    add_banner: Some(banner),
                    add_handle,
                    add_role,
                    ..KeptForms::default()
                },
            )
            .await
        }
    }
}

async fn change_member(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<MemberForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "change member").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    match portal
        .gateway
        .tracker(Some(&bearer))
        .change_member(&key, &form.user, &form.role, &form.shown_role)
        .await
    {
        Ok(_) => Redirect::to(&at.settings_href()).into_response(),
        Err(error) => {
            refuse_or_fail(
                &portal,
                &session,
                at,
                "change member",
                error,
                "Changing member roles is unavailable right now. Try again later.",
                false,
                |banner| KeptForms { member_banner: Some(banner), ..KeptForms::default() },
            )
            .await
        }
    }
}

async fn remove_member(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<MemberForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "remove member").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    match portal
        .gateway
        .tracker(Some(&bearer))
        .remove_member(&key, &form.user, &form.shown_role)
        .await
    {
        Ok(()) => Redirect::to(&at.settings_href()).into_response(),
        Err(error) => {
            refuse_or_fail(
                &portal,
                &session,
                at,
                "remove member",
                error,
                "Removing members is unavailable right now. Try again later.",
                false,
                |banner| KeptForms { member_banner: Some(banner), ..KeptForms::default() },
            )
            .await
        }
    }
}

async fn add_area(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<AddAreaForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "add area").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    match portal.gateway.tracker(Some(&bearer)).add_area(&key, form.name.trim()).await {
        Ok(_) => Redirect::to(&at.settings_href()).into_response(),
        Err(error) => {
            let add_area_name = form.name;
            refuse_or_fail(
                &portal,
                &session,
                at,
                "add area",
                error,
                "Adding areas is unavailable right now. Try again later.",
                false,
                |banner| KeptForms {
                    area_banner: Some(banner),
                    add_area_name,
                    ..KeptForms::default()
                },
            )
            .await
        }
    }
}

async fn rename_area(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<RenameAreaForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "rename area").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    match portal
        .gateway
        .tracker(Some(&bearer))
        .rename_area(&key, &form.area, form.name.trim())
        .await
    {
        Ok(_) => Redirect::to(&at.settings_href()).into_response(),
        Err(error) => {
            let rename_area = Some((form.area, form.name));
            refuse_or_fail(
                &portal,
                &session,
                at,
                "rename area",
                error,
                "Renaming areas is unavailable right now. Try again later.",
                true,
                |banner| KeptForms {
                    area_banner: Some(banner),
                    rename_area,
                    ..KeptForms::default()
                },
            )
            .await
        }
    }
}

async fn archive_area(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<ArchiveAreaForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "archive area").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    match portal.gateway.tracker(Some(&bearer)).archive_area(&key, &form.area).await {
        Ok(()) => Redirect::to(&at.settings_href()).into_response(),
        Err(error) => {
            refuse_or_fail(
                &portal,
                &session,
                at,
                "archive area",
                error,
                "Archiving areas is unavailable right now. Try again later.",
                true,
                |banner| KeptForms { area_banner: Some(banner), ..KeptForms::default() },
            )
            .await
        }
    }
}

async fn delete(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<SettingsPath>,
    Form(form): Form<DeleteForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &path, "delete project").await {
        Ok(at) => at,
        Err(response) => return response,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    match portal.gateway.tracker(Some(&bearer)).delete_project(&key, &form.confirm_key).await {
        Ok(()) => Redirect::to("/tracker").into_response(),
        Err(error) => {
            let confirm_key = form.confirm_key;
            refuse_or_fail(
                &portal,
                &session,
                at,
                "delete project",
                error,
                "Deleting the project is unavailable right now. Try again later.",
                false,
                |banner| KeptForms {
                    delete_banner: Some(banner),
                    confirm_key,
                    ..KeptForms::default()
                },
            )
            .await
        }
    }
}

#[cfg(test)]
#[path = "tracker_settings_pages_tests.rs"]
mod tests;
