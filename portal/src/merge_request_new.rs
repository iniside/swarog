//! The new merge request form, `GET /r/{id}/mr/new?base=&head=` (a missing `base` is the repository's default branch),
//! and its `POST /r/{id}/mr/new`: review.create with the two branches by id (the form names them), the title, the
//! description, draft, the labels and the reviewers by handle. The form checks the session's CSRF token before any call and sends review.create once, since it is not safe
//! to send twice: an open it took answers 303 to the new merge request's page, so a reload never sends it again; a
//! refusal is the form again with the refusal as a banner over the values sent, and a Conflict (an open merge request
//! of these branches exists) links the repository's open merge requests, since review.list cannot filter by branch.

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::branch_names::id_of;
use crate::browse_pages::{failed, open_counting, page, signed_in, Opened};
use crate::gateway::review::NewMergeRequest;
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::lore::{BranchQuery, RepositoryId};
use crate::manage_pages::Banner;
use crate::merge_request_pages::{checked, comma_list, query_value, refusal, token};
use crate::pages::encode_path;
use crate::session::Session;
use crate::views::User;
use crate::Portal;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/new", get(view).post(create))
}

/// The two branch names; an empty base is the repository's default branch.
#[derive(Default, Deserialize)]
#[serde(default)]
struct NewParams {
    base: String,
    head: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewForm {
    csrf: Option<String>,
    base: String,
    head: String,
    title: String,
    description: String,
    /// Present when the box is ticked.
    draft: Option<String>,
    labels: String,
    reviewers: String,
}

#[derive(Default, Serialize)]
struct NewPage {
    title: String,
    user: Option<User>,
    repo_name: String,
    repo_href: String,
    base: String,
    head: String,
    banner: Option<Banner>,
    /// A Conflict's link to the repository's open merge requests; empty otherwise.
    open_href: String,
    mr_title: String,
    description: String,
    draft: bool,
    labels: String,
    reviewers: String,
    /// Every listed branch name, the default first: the Into and From selects' options.
    names: Vec<String>,
    /// The repository lists more branches than `names` holds: the branches are free-text inputs, since a select
    /// would hide the branches past the cap.
    cut: bool,
    /// The compare page of these two branches.
    compare_href: String,
    /// The labels `labels` holds, one chip each.
    label_chips: Vec<String>,
}

/// The id review keeps for the branch named `name` of `opened`: from its listing, else, when the listing is cut, one
/// read by name; none for a name no branch has.
async fn branch_named(opened: &Opened<'_>, name: &str) -> Result<Option<String>, BrowseError> {
    let listed = opened.branches.entries.iter().chain([&opened.default_branch]).find(|branch| branch.name == name);
    if let Some(branch) = listed {
        return Ok(Some(id_of(branch)));
    }
    if !opened.branches.cut || name.is_empty() {
        return Ok(None);
    }
    match opened.repo.branch(BranchQuery::Name(name.to_string())).await {
        Ok(branch) => Ok(Some(id_of(&branch))),
        Err(BrowseError::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The form for repository `id` over `model`'s values, with `status`; a repository the user cannot read is its page.
async fn render(portal: &Portal, session: &Session, id: &str, model: NewPage, status: StatusCode) -> Response {
    match open_counting(portal, Some(session), id, false).await {
        Ok(opened) => filled(portal, session, &opened, model, status).await,
        Err(error) => failed(portal, Some(session), &error).await,
    }
}

/// The form for `opened` over `model`'s values, with `status`.
async fn filled(portal: &Portal, session: &Session, opened: &Opened<'_>, model: NewPage, status: StatusCode) -> Response {
    let base = if model.base.is_empty() { opened.default_branch.name.clone() } else { model.base.clone() };
    let view = opened.view(portal);
    let default_name = &opened.default_branch.name;
    let names = std::iter::once(default_name.clone())
        .chain(opened.branches.entries.iter().map(|branch| branch.name.clone()).filter(|name| name != default_name))
        .collect();
    let compare_href = format!("{}/compare?base={}&head={}", view.href, query_value(&base), query_value(&model.head));
    let label_chips = comma_list(&model.labels);
    let model = NewPage {
        title: format!("New merge request · {}", view.name),
        user: signed_in(portal, Some(session)).await,
        repo_name: view.name,
        repo_href: view.href,
        base,
        names,
        cut: opened.branches.cut,
        compare_href,
        label_chips,
        ..model
    };
    let mut response = page(portal, "merge-request-new.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    params: Result<Query<NewParams>, QueryRejection>,
) -> Response {
    let NewParams { base, head } = params.map(|Query(params)| params).unwrap_or_default();
    render(&portal, &session, &id, NewPage { base, head, ..NewPage::default() }, StatusCode::OK).await
}

async fn create(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<NewForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "create a merge request").await {
        return refusal;
    }
    let Some(repository) = RepositoryId::parse(&id).map(|id| id.hex()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let opened = match open_counting(&portal, Some(&session), &id, false).await {
        Ok(opened) => opened,
        Err(error) => return failed(&portal, Some(&session), &error).await,
    };
    let (source, target) = match tokio::join!(branch_named(&opened, &form.head), branch_named(&opened, &form.base)) {
        (Ok(Some(source)), Ok(Some(target))) => (source, target),
        (Err(error), _) | (_, Err(error)) => return failed(&portal, Some(&session), &error).await,
        (Ok(source), Ok(_)) => {
            let unknown = if source.is_none() { &form.head } else { &form.base };
            let banner = Banner::err(format!("There is no branch named \"{unknown}\"."));
            let model = kept(form, Some(banner), String::new());
            return filled(&portal, &session, &opened, model, StatusCode::BAD_REQUEST).await;
        }
    };
    let (labels, reviewers) = (comma_list(&form.labels), comma_list(&form.reviewers));
    let new = NewMergeRequest {
        repository: &repository,
        source_branch: &source,
        target_branch: &target,
        title: &form.title,
        description: &form.description,
        draft: form.draft.is_some(),
        labels: &labels,
        reviewers: &reviewers,
    };
    let token = token(&session).await;
    let error = match portal.gateway.review(&token).create(&new).await {
        Ok(created) => return Redirect::to(&format!("/r/{repository}/mr/{}", encode_path(&created.id))).into_response(),
        Err(error) => error,
    };
    let open_href = match &error {
        OpError::Conflict(_) => format!("/r/{repository}/merge-requests"),
        _ => String::new(),
    };
    let (status, banner) = match refusal(&portal, &session, error, "Creating a merge request", "new").await {
        Ok(refused) => refused,
        Err(page) => return *page,
    };
    filled(&portal, &session, &opened, kept(form, Some(banner), open_href), status).await
}

/// The form over the values `form` sent, with `banner` and `open_href`.
fn kept(form: NewForm, banner: Option<Banner>, open_href: String) -> NewPage {
    NewPage {
        base: form.base,
        head: form.head,
        banner,
        open_href,
        mr_title: form.title,
        description: form.description,
        draft: form.draft.is_some(),
        labels: form.labels,
        reviewers: form.reviewers,
        ..NewPage::default()
    }
}

#[cfg(test)]
#[path = "merge_request_new_tests.rs"]
mod tests;
