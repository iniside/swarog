//! The my agents page, `GET /agents`: the signed-in user's agent accounts (`accounts.listAgents`) with "n of 32", a Create
//! form, and per agent its status, Disable or Enable, a Delete confirmed by typing the agent's handle, and the
//! `tracker agent session` command to copy, by the agent's id with a default profile name, so it needs no quoting. The page never issues a session nor shows a token.
//! Its forms `POST /agents/create`, `/agents/disable`, `/agents/enable` and `/agents/delete` check the session's CSRF
//! token before any call, send their op once and answer 303 to `/agents`; a refusal is the page again with the refusal
//! as a banner. A list the gateway refuses is told apart by its body: an agent caller, or the portal's API-key policy.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, page, signed_in};
use crate::gateway::accounts::{AgentSummary, SuspendedBy, MAX_AGENTS_PER_PARENT};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::pages::rfc3339_ms;
use crate::pages_history::{clock, date};
use crate::session::Session;
use crate::Portal;

/// The accounts module's Forbidden of an agent caller (`modules/accounts` `AGENT_OWNS_NO_AGENTS`).
const AGENT_OWNS_NO_AGENTS: &str = "an agent cannot own agents";
/// The gateway's Forbidden of an API key whose policy lacks the op (`modules/gateway` `KeyDenial::Forbidden`).
const KEY_POLICY_FORBIDS: &str = "api key policy forbids this operation";
/// `accounts.enableAgent`, Forbidden: an operator holds the agent's suspension.
const OPERATOR_SUSPENDED: &str = "an operator suspended this agent";
/// `accounts.createAgent`, Invalid and Conflict.
const NAME_REQUIRED: &str = "display name is required";
const NAME_TOO_LONG: &str = "display name too long";
const LIMIT_REACHED: &str = "agent limit reached";
const NO_FREE_HANDLE: &str = "display name has no free handle";

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/agents", get(agents))
        .route("/agents/create", post(create))
        .route("/agents/disable", post(disable))
        .route("/agents/enable", post(enable))
        .route("/agents/delete", post(delete))
}

/// One agent as the page lists it.
#[derive(Serialize)]
struct Row {
    id: String,
    display_name: String,
    handle: String,
    created: String,
    /// `active`, `disabled` (by its parent), `operator` (suspended by an operator) or `held` (the parent's own account is
    /// suspended).
    status: &'static str,
    /// The form the row offers: `disable`, `enable` or none.
    action: Option<&'static str>,
    command: String,
}

impl Row {
    fn of(agent: AgentSummary) -> Row {
        let (status, action) = match (agent.suspended, agent.suspended_by) {
            (false, _) => ("active", Some("disable")),
            (true, SuspendedBy::Parent) => ("disabled", Some("enable")),
            (true, SuspendedBy::Operator) => ("operator", None),
            (true, SuspendedBy::None) => ("held", None),
        };
        let created = rfc3339_ms(&agent.created_at)
            .map(|ms| format!("{} {} UTC", date(ms), clock(ms)))
            .unwrap_or(agent.created_at);
        let command = session_command(&agent.id);
        Row {
            id: agent.id,
            display_name: agent.display_name,
            handle: agent.handle,
            created,
            status,
            action,
            command,
        }
    }
}

/// The CLI command that opens a session for the agent `id` (a UUID) into profile `agent-<first 8 hex of the id>`.
/// Both are `[A-Za-z0-9-]`, so the command needs no quoting and runs verbatim in bash, cmd and PowerShell.
fn session_command(id: &str) -> String {
    let short: String = id.chars().take(8).collect();
    format!("tracker agent session {id} --profile agent-{short}")
}

#[derive(Serialize)]
struct AgentsPage {
    title: &'static str,
    user: Option<crate::views::User>,
    nav: &'static str,
    banners: Vec<Banner>,
    /// None: the list was not read (refused or unavailable), never an empty list.
    rows: Option<Vec<Row>>,
    count: usize,
    limit: usize,
    full: bool,
    kept: Kept,
}

/// What a refused form sent, shown again.
#[derive(Default, Serialize)]
struct Kept {
    display_name: String,
    /// The id of the agent whose delete form stays open.
    deleting: String,
    confirm: String,
}

/// The banner of a Forbidden whose body is `reason`, while `doing` something.
fn forbidden(reason: &str, doing: &str) -> Banner {
    match reason {
        AGENT_OWNS_NO_AGENTS => Banner::err("An agent cannot own agents. You are signed in as an agent; sign in as yourself to manage agents."),
        KEY_POLICY_FORBIDS => Banner::err(
            "Refused by the API-key policy: the key this portal uses may not manage agents. Rerun the installer to refresh it, then try again.",
        ),
        OPERATOR_SUSPENDED => Banner::err("Enable refused: an operator suspended this agent. Only an operator can lift it."),
        other => Banner::err(format!("{doing} was refused: {other}")),
    }
}

/// The status and banner of a refused op; none for an error that is the error page.
fn refusal(error: &OpError, doing: &str) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Forbidden(reason) => (StatusCode::FORBIDDEN, forbidden(reason, doing)),
        OpError::Invalid(reason) => (
            StatusCode::BAD_REQUEST,
            match reason.as_str() {
                NAME_REQUIRED => Banner::err("Display name is required. Enter a display name to create an agent."),
                NAME_TOO_LONG => Banner::err("Display name is too long. Shorten the display name and try again."),
                other => Banner::err(format!("{doing} was refused: {other}")),
            },
        ),
        OpError::Conflict(reason) => (
            StatusCode::CONFLICT,
            match reason.as_str() {
                LIMIT_REACHED => Banner::err(format!(
                    "Limit reached. You already own {MAX_AGENTS_PER_PARENT} agents; delete one first."
                )),
                NO_FREE_HANDLE => Banner::err(
                    "No free handle: every handle for that display name is taken. Choose a different display name.",
                ),
                other => Banner::err(format!("{doing} was refused: {other}")),
            },
        ),
        OpError::NotFound => (StatusCode::NOT_FOUND, not_yours()),
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err(format!("{doing} is unavailable right now. Try again later.")),
        ),
        OpError::Unauthorized | OpError::Failed(_) => return None,
    })
}

/// The banner of an agent id the caller's list does not hold.
fn not_yours() -> Banner {
    Banner::err("That agent is not one of yours. It may have been deleted.")
}

/// The page with `banner` over it, answered with `status` (a refused list answers its own).
async fn render(
    portal: &Portal,
    session: &Session,
    banner: Option<Banner>,
    status: StatusCode,
    kept: Kept,
) -> Response {
    let token = token(session).await;
    let agents = portal.gateway.agents(&token);
    let (listed, user) = tokio::join!(agents.list(), signed_in(portal, Some(session)));
    listed_page(
        portal,
        session,
        Listed {
            listed,
            user,
            listing: "Listing your agents",
        },
        banner,
        status,
        kept,
    )
    .await
}

/// A list already read: its outcome, the signed-in user, and what a refusal of it says was being done.
struct Listed<'a> {
    listed: Result<Vec<AgentSummary>, OpError>,
    user: Option<crate::views::User>,
    listing: &'a str,
}

/// The page over the list `read`, with `banner` over it, answered with `status` (a refused list answers its own).
async fn listed_page(
    portal: &Portal,
    session: &Session,
    read: Listed<'_>,
    banner: Option<Banner>,
    status: StatusCode,
    kept: Kept,
) -> Response {
    let Listed { listed, user, listing } = read;
    let mut banners: Vec<Banner> = banner.into_iter().collect();
    let mut status = status;
    let rows = match listed {
        Ok(listed) => Some(listed.into_iter().map(Row::of).collect::<Vec<_>>()),
        Err(error) => {
            let Some((refused, shown)) = refusal(&error, listing) else {
                return failed(portal, Some(session), &BrowseError::from(error)).await;
            };
            tracing::warn!("the agents of {} were not listed: {error}", session.user_id);
            if banners.is_empty() {
                status = refused;
            }
            if !banners.contains(&shown) {
                banners.push(shown);
            }
            None
        }
    };
    let count = rows.as_ref().map_or(0, Vec::len);
    let model = AgentsPage {
        title: "My agents",
        user,
        nav: "agents",
        banners,
        rows,
        count,
        limit: MAX_AGENTS_PER_PARENT,
        full: count >= MAX_AGENTS_PER_PARENT,
        kept,
    };
    let mut response = page(portal, "agents.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn agents(State(portal): State<Arc<Portal>>, Extension(session): Extension<Arc<Session>>) -> Response {
    render(&portal, &session, None, StatusCode::OK, Kept::default()).await
}

/// 303 to the page when the op went through; else the page with the refusal's banner and `kept`, or the error page.
/// The op is never sent again.
async fn answered<T>(
    portal: &Portal,
    session: &Session,
    sent: Result<T, OpError>,
    doing: &str,
    kept: Kept,
) -> Response {
    let error = match sent {
        Ok(_) => return Redirect::to("/agents").into_response(),
        Err(error) => error,
    };
    let Some((status, banner)) = refusal(&error, doing) else {
        return failed(portal, Some(session), &BrowseError::from(error)).await;
    };
    tracing::warn!("{doing} for {} refused: {error}", session.user_id);
    render(portal, session, Some(banner), status, kept).await
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CreateForm {
    csrf: Option<String>,
    display_name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AgentForm {
    csrf: Option<String>,
    agent_id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DeleteForm {
    csrf: Option<String>,
    agent_id: String,
    /// The handle the user typed.
    confirm_name: String,
}

fn csrf_refused(session: &Session, csrf: Option<&str>, doing: &str) -> Option<Response> {
    if csrf_ok(session, csrf) {
        return None;
    }
    tracing::warn!("{doing} refused: the form does not carry the session's CSRF token");
    Some(StatusCode::FORBIDDEN.into_response())
}

async fn create(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<CreateForm>,
) -> Response {
    if let Some(refused) = csrf_refused(&session, form.csrf.as_deref(), "creating an agent") {
        return refused;
    }
    let token = token(&session).await;
    let sent = portal.gateway.agents(&token).create(&form.display_name).await;
    let kept = Kept {
        display_name: form.display_name,
        ..Kept::default()
    };
    answered(&portal, &session, sent, "Creating an agent", kept).await
}

async fn disable(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<AgentForm>,
) -> Response {
    if let Some(refused) = csrf_refused(&session, form.csrf.as_deref(), "disabling an agent") {
        return refused;
    }
    let token = token(&session).await;
    let sent = portal.gateway.agents(&token).disable(&form.agent_id).await;
    answered(&portal, &session, sent, "Disabling the agent", Kept::default()).await
}

async fn enable(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<AgentForm>,
) -> Response {
    if let Some(refused) = csrf_refused(&session, form.csrf.as_deref(), "enabling an agent") {
        return refused;
    }
    let token = token(&session).await;
    let sent = portal.gateway.agents(&token).enable(&form.agent_id).await;
    answered(&portal, &session, sent, "Enabling the agent", Kept::default()).await
}

/// Deletes the agent the form names once the typed handle is its handle, read from the caller's list; a mismatch is
/// the page with the delete form still open. A refusal before the delete is sent shows that one list read, never a
/// second one.
async fn delete(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<DeleteForm>,
) -> Response {
    if let Some(refused) = csrf_refused(&session, form.csrf.as_deref(), "deleting an agent") {
        return refused;
    }
    let token = token(&session).await;
    let agents = portal.gateway.agents(&token);
    let doing = "Deleting the agent";
    let (listed, user) = tokio::join!(agents.list(), signed_in(&portal, Some(&session)));
    let found = listed
        .as_ref()
        .ok()
        .and_then(|rows| rows.iter().find(|agent| agent.id == form.agent_id));
    let (id, handle) = match found {
        Some(agent) => (agent.id.clone(), agent.handle.clone()),
        None => {
            let (banner, status) = match &listed {
                Ok(_) => {
                    tracing::warn!(
                        "{doing} for {} refused: agent {} is not listed",
                        session.user_id,
                        form.agent_id
                    );
                    (Some(not_yours()), StatusCode::NOT_FOUND)
                }
                Err(_) => (None, StatusCode::OK),
            };
            let read = Listed {
                listed,
                user,
                listing: doing,
            };
            return listed_page(&portal, &session, read, banner, status, Kept::default()).await;
        }
    };
    if form.confirm_name != handle {
        tracing::warn!("the delete of agent {id} refused: the typed handle is not its handle");
        let banner = Banner::err(format!("Type the handle {handle} exactly to delete this agent."));
        let kept = Kept {
            deleting: id,
            confirm: form.confirm_name,
            ..Kept::default()
        };
        let read = Listed {
            listed,
            user,
            listing: "Listing your agents",
        };
        return listed_page(&portal, &session, read, Some(banner), StatusCode::BAD_REQUEST, kept).await;
    }
    let sent = agents.delete(&id).await;
    answered(&portal, &session, sent, doing, Kept::default()).await
}

#[cfg(test)]
#[path = "agents_pages_tests.rs"]
mod tests;
