use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, signed_in};
use crate::gateway::tracker_types::{LinkChange, RecordDecision, SetFields, SetState};
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::session::Session;
use crate::tracker_item_detail::{
    item_project_key, parse_flags, render_item_with_forms, ItemPath, KeptForms, Located, PageParams,
};
use crate::tracker_pages::{banner_of, project_not_found, valid_project_key};
use crate::Portal;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct EditForm {
    #[serde(skip_serializing)]
    pub(crate) csrf: Option<String>,
    pub(crate) expected_version: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: String,
    pub(crate) area: String,
    pub(crate) owner: String,
    pub(crate) delegate: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct StateForm {
    #[serde(skip_serializing)]
    pub(crate) csrf: Option<String>,
    pub(crate) expected_version: String,
    pub(crate) state: String,
    pub(crate) subject: String,
    pub(crate) decided_by: String,
    pub(crate) what: String,
    pub(crate) quote: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct CommentForm {
    #[serde(skip_serializing)]
    pub(crate) csrf: Option<String>,
    pub(crate) body: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct DecisionForm {
    #[serde(skip_serializing)]
    pub(crate) csrf: Option<String>,
    pub(crate) decided_by: String,
    pub(crate) what: String,
    pub(crate) quote: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct LinkForm {
    #[serde(skip_serializing)]
    pub(crate) csrf: Option<String>,
    pub(crate) kind: String,
    pub(crate) to_kind: String,
    pub(crate) to: String,
}

/// The milestone picker's form: `milestone` is the id of the milestone to put the item on, empty for none.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct MilestoneForm {
    csrf: Option<String>,
    expected_version: String,
    milestone: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct UnclaimForm {
    csrf: Option<String>,
}

fn check_route(key: &str, item: &str) -> bool {
    valid_project_key(key) && item_project_key(item) == Some(key)
}

/// The item a mutation's form came from: under `/t/{key}` the route must name one of the project's items; under
/// `/r/{id}` [`Located::find`] already checked that.
async fn locate(portal: &Portal, session: &Session, path: ItemPath) -> Result<Located, Box<Response>> {
    let at = Located::find(portal, Some(session), path).await?;
    if !check_route(&at.key, &at.item) {
        return Err(Box::new(project_not_found(
            portal,
            signed_in(portal, Some(session)).await,
        )));
    }
    Ok(at)
}

async fn refuse_or_fail(
    portal: &Portal,
    session: &Session,
    at: Located,
    error: crate::gateway::OpError,
    unavailable_msg: &str,
    keep_not_found_banner: bool,
    kept: KeptForms,
) -> Response {
    let Some((status, banner)) = banner_of(&error, unavailable_msg) else {
        return failed(portal, Some(session), &BrowseError::from(error)).await;
    };
    if status == StatusCode::NOT_FOUND && !keep_not_found_banner {
        return project_not_found(portal, signed_in(portal, Some(session)).await);
    }
    let banner = if status == StatusCode::NOT_FOUND {
        Banner::err("The target item or link was not found.")
    } else {
        banner
    };
    tracing::warn!("tracker mutation on {:?} refused: {error}", at.item);
    render_item_with_forms(
        portal,
        Some(session),
        at,
        PageParams::default(),
        kept,
        Some(banner),
        status,
    )
    .await
}

pub(crate) async fn set_fields(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<ItemPath>,
    Form(form): Form<EditForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker set fields refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let at = match locate(&portal, &session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let item = at.item.clone();
    let expected_version = form.expected_version.trim().parse::<i64>().unwrap_or(0);
    let flags = parse_flags(&form.flags);
    let mut clear: Vec<String> = Vec::new();
    if form.body.is_empty() {
        clear.push("body".to_string());
    }
    if form.priority.is_empty() {
        clear.push("priority".to_string());
    }
    if flags.is_empty() {
        clear.push("flags".to_string());
    }
    if form.area.is_empty() {
        clear.push("area".to_string());
    }
    if form.delegate.trim().is_empty() {
        clear.push("delegate".to_string());
    }
    let bearer = token(&session).await;
    let payload = SetFields {
        expected_version,
        title: form.title.trim(),
        body: &form.body,
        item_type: &form.item_type,
        priority: &form.priority,
        flags: &flags,
        area: &form.area,
        owner: form.owner.trim(),
        delegate: form.delegate.trim(),
        clear: &clear,
        on_behalf_of: form.on_behalf_of.trim(),
        model: form.model.trim(),
    };
    match portal.gateway.tracker(Some(&bearer)).set_fields(&item, &payload).await {
        Ok(updated) => Redirect::to(&at.href(&updated.key)).into_response(),
        Err(error) => {
            let kept = KeptForms {
                edit: Some(form),
                ..KeptForms::default()
            };
            refuse_or_fail(
                &portal,
                &session,
                at,
                error,
                "Updating item fields is unavailable right now. Try again later.",
                false,
                kept,
            )
            .await
        }
    }
}

pub(crate) async fn set_state(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<ItemPath>,
    Form(form): Form<StateForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker set state refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let at = match locate(&portal, &session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let item = at.item.clone();
    let expected_version = form.expected_version.trim().parse::<i64>().unwrap_or(0);
    let bearer = token(&session).await;
    let payload = SetState {
        expected_version,
        state: &form.state,
        subject: form.subject.trim(),
        decided_by: form.decided_by.trim(),
        what: form.what.trim(),
        quote: form.quote.trim(),
        on_behalf_of: form.on_behalf_of.trim(),
        model: form.model.trim(),
    };
    match portal.gateway.tracker(Some(&bearer)).set_state(&item, &payload).await {
        Ok(updated) => Redirect::to(&at.href(&updated.key)).into_response(),
        Err(error) => {
            let kept = KeptForms {
                state: Some(form),
                ..KeptForms::default()
            };
            refuse_or_fail(
                &portal,
                &session,
                at,
                error,
                "Changing item state is unavailable right now. Try again later.",
                false,
                kept,
            )
            .await
        }
    }
}

pub(crate) async fn set_milestone(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<ItemPath>,
    Form(form): Form<MilestoneForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker set milestone refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let at = match locate(&portal, &session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let item = at.item.clone();
    let expected_version = form.expected_version.trim().parse::<i64>().unwrap_or(0);
    let bearer = token(&session).await;
    match portal
        .gateway
        .tracker(Some(&bearer))
        .set_item_milestone(&item, expected_version, form.milestone.trim())
        .await
    {
        Ok(updated) => Redirect::to(&at.href(&updated.key)).into_response(),
        Err(error) => {
            refuse_or_fail(
                &portal,
                &session,
                at,
                error,
                "Changing the item's milestone is unavailable right now. Try again later.",
                false,
                KeptForms::default(),
            )
            .await
        }
    }
}

pub(crate) async fn comment(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<ItemPath>,
    Form(form): Form<CommentForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker comment refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let at = match locate(&portal, &session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let item = at.item.clone();
    let bearer = token(&session).await;
    match portal
        .gateway
        .tracker(Some(&bearer))
        .comment(&item, &form.body, form.on_behalf_of.trim(), form.model.trim())
        .await
    {
        Ok(_) => Redirect::to(&at.href(&item)).into_response(),
        Err(error) => {
            let kept = KeptForms {
                comment: Some(form),
                ..KeptForms::default()
            };
            refuse_or_fail(
                &portal,
                &session,
                at,
                error,
                "Posting comments is unavailable right now. Try again later.",
                false,
                kept,
            )
            .await
        }
    }
}

pub(crate) async fn record_decision(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<ItemPath>,
    Form(form): Form<DecisionForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker record decision refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let at = match locate(&portal, &session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let item = at.item.clone();
    let bearer = token(&session).await;
    let payload = RecordDecision {
        decided_by: form.decided_by.trim(),
        what: form.what.trim(),
        quote: form.quote.trim(),
        on_behalf_of: form.on_behalf_of.trim(),
        model: form.model.trim(),
    };
    match portal
        .gateway
        .tracker(Some(&bearer))
        .record_decision(&item, &payload)
        .await
    {
        Ok(_) => Redirect::to(&at.href(&item)).into_response(),
        Err(error) => {
            let kept = KeptForms {
                decision: Some(form),
                ..KeptForms::default()
            };
            refuse_or_fail(
                &portal,
                &session,
                at,
                error,
                "Recording decisions is unavailable right now. Try again later.",
                false,
                kept,
            )
            .await
        }
    }
}

pub(crate) async fn link(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<ItemPath>,
    Form(form): Form<LinkForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker link refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let at = match locate(&portal, &session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let item = at.item.clone();
    let bearer = token(&session).await;
    let payload = LinkChange {
        kind: form.kind.trim(),
        to_kind: form.to_kind.trim(),
        to: form.to.trim(),
        on_behalf_of: "",
        model: "",
    };
    match portal.gateway.tracker(Some(&bearer)).link(&item, &payload).await {
        Ok(_) => Redirect::to(&at.href(&item)).into_response(),
        Err(error) => {
            let kept = KeptForms {
                link: Some(form),
                ..KeptForms::default()
            };
            refuse_or_fail(
                &portal,
                &session,
                at,
                error,
                "Linking items is unavailable right now. Try again later.",
                true,
                kept,
            )
            .await
        }
    }
}

pub(crate) async fn unlink(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<ItemPath>,
    Form(form): Form<LinkForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker unlink refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let at = match locate(&portal, &session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let item = at.item.clone();
    let bearer = token(&session).await;
    let payload = LinkChange {
        kind: form.kind.trim(),
        to_kind: form.to_kind.trim(),
        to: form.to.trim(),
        on_behalf_of: "",
        model: "",
    };
    match portal.gateway.tracker(Some(&bearer)).unlink(&item, &payload).await {
        Ok(()) => Redirect::to(&at.href(&item)).into_response(),
        Err(error) => {
            refuse_or_fail(
                &portal,
                &session,
                at,
                error,
                "Removing links is unavailable right now. Try again later.",
                true,
                KeptForms::default(),
            )
            .await
        }
    }
}

pub(crate) async fn unclaim(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<ItemPath>,
    Form(form): Form<UnclaimForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker unclaim refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let at = match locate(&portal, &session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let item = at.item.clone();
    let bearer = token(&session).await;
    match portal.gateway.tracker(Some(&bearer)).unclaim(&item, "").await {
        Ok(updated) => Redirect::to(&at.href(&updated.key)).into_response(),
        Err(error) => {
            refuse_or_fail(
                &portal,
                &session,
                at,
                error,
                "Releasing the claim is unavailable right now. Try again later.",
                false,
                KeptForms::default(),
            )
            .await
        }
    }
}
