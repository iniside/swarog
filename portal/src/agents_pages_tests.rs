//! The my agents page end to end over the fake gateway: the list (one GET `accounts.listAgents` on the session's
//! bearer) with every row state and its one action, the session command by id, "n of 32" with Create disabled at
//! the limit, the empty list; the Create, Disable, Enable and typed-handle Delete forms (CSRF first, one op call, 303 to
//! the page, a refusal's banner, the module's refusals the fake does not decide, an unavailable accounts and the API-key
//! policy on a form, the delete reading the list once); and a refused list told apart by its body: an agent caller, the
//! API-key policy.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use serde_json::Value;

use super::{refusal, session_command};
use crate::fake_gateway::Call;
use crate::gateway::accounts::MAX_AGENTS_PER_PARENT;
use crate::gateway::OpError;
use crate::merge_request_pages::tests::{encoded, fixture, Fixture};

const CREATE_FORM: &str = r#"<form class="create" method="post" action="/agents/create">"#;

impl Fixture {
    /// Adds an agent named `name` held by `suspended_by`; answers its id and handle.
    fn agent(&self, name: &str, suspended_by: &str) -> (String, String) {
        let row: Value = self.gateway.state.lock().unwrap().agents.add(name, suspended_by);
        (
            row["id"].as_str().unwrap().to_string(),
            row["handle"].as_str().unwrap().to_string(),
        )
    }

    fn agent_calls(&self) -> Vec<Call> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.starts_with("/accounts/agents"))
            .collect()
    }

    /// Posts `form` to `path`, with the session's CSRF token when `signed`: the status, the Location header and the body.
    async fn agents_post(&self, path: &str, form: &str, signed: bool) -> (StatusCode, Option<String>, String) {
        let form = if signed {
            format!("csrf={}&{form}", self.session.csrf)
        } else {
            form.to_string()
        };
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.respond(request, Body::from(form)).await
    }
}

/// The text of the session command for agent `id` as the page shows it.
fn shown_command(id: &str) -> String {
    format!("tracker agent session {id} --profile agent-{}", &id[..8])
}

/// The row of the page whose display name is `name`.
fn row<'a>(page: &'a str, name: &str) -> &'a str {
    let at = page
        .find(&format!("<tr><td>{name}</td>"))
        .unwrap_or_else(|| panic!("{name} not listed: {page}"));
    let end = page[at..].find("</tr>").unwrap() + at;
    &page[at..end]
}

#[tokio::test]
async fn the_page_lists_every_state_with_its_one_action_and_the_session_command_by_id() {
    let f = fixture().await;
    let (live, live_handle) = f.agent("Build helper", "none");
    let (disabled, _) = f.agent("Lighting bot", "parent");
    f.agent("Review assistant", "operator");
    let (status, page) = f.page("/agents").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let calls = f.agent_calls();
    assert_eq!(calls.len(), 1, "one list call: {calls:?}");
    assert_eq!(
        (calls[0].method.as_str(), calls[0].path.as_str()),
        ("GET", "/accounts/agents")
    );
    assert!(
        calls[0].bearer.as_deref().is_some_and(|b| b.starts_with("Bearer ")),
        "the session's bearer"
    );
    assert!(page.contains("Agents you own. 3 of 32."), "{page}");
    assert!(
        page.contains(r#"class="nav-item active" href="/agents""#),
        "the nav entry is on: {page}"
    );
    assert!(
        page.contains(CREATE_FORM) && !page.contains(" disabled>Create"),
        "Create is offered: {page}"
    );

    let active = row(&page, "Build helper");
    assert!(active.contains(r#"<span class="badge ok">active</span>"#), "{active}");
    assert!(
        active.contains(r#"action="/agents/disable""#)
            && active.contains(&format!(r#"name="agent_id" value="{live}""#)),
        "{active}"
    );
    assert!(!active.contains("/agents/enable"), "{active}");
    assert!(active.contains(&shown_command(&live)), "{active}");
    assert_eq!(live_handle, "Build helper#1001");

    let parent = row(&page, "Lighting bot");
    assert!(
        parent.contains(r#"<span class="badge plain">disabled</span>"#),
        "{parent}"
    );
    assert!(
        parent.contains(r#"action="/agents/enable""#)
            && parent.contains(&disabled)
            && !parent.contains("/agents/disable"),
        "{parent}"
    );

    let operator = row(&page, "Review assistant");
    assert!(operator.contains("Suspended by an operator."), "{operator}");
    assert!(
        !operator.contains("/agents/enable") && !operator.contains("/agents/disable"),
        "no Enable for an operator's suspension: {operator}"
    );
    assert!(operator.contains("Delete"), "{operator}");
    assert!(
        !page.contains("access_token") && !page.contains("/sessions"),
        "the page issues no session: {page}"
    );
}

#[tokio::test]
async fn agents_held_by_the_parents_own_suspension_show_suspended_with_no_action() {
    let f = fixture().await;
    f.agent("Build helper", "none");
    f.agent("Lighting bot", "parent");
    f.gateway.state.lock().unwrap().agents.hold_all();
    let (_, page) = f.page("/agents").await;
    let held = row(&page, "Build helper");
    assert!(held.contains("Your account is suspended"), "{held}");
    assert!(
        !held.contains("/agents/enable") && !held.contains("/agents/disable"),
        "{held}"
    );
    let parent = row(&page, "Lighting bot");
    assert!(
        parent.contains(r#"action="/agents/enable""#),
        "its own disable is still lifted by Enable: {parent}"
    );
}

#[tokio::test]
async fn an_empty_list_offers_create_and_the_limit_disables_it() {
    let f = fixture().await;
    let (_, page) = f.page("/agents").await;
    assert!(
        page.contains("Agents you own. 0 of 32.") && page.contains("You have no agents yet."),
        "{page}"
    );
    assert!(
        page.contains(CREATE_FORM) && !page.contains(" disabled>Create"),
        "{page}"
    );
    for n in 0..MAX_AGENTS_PER_PARENT {
        f.agent(&format!("Agent {n}"), "none");
    }
    let (_, page) = f.page("/agents").await;
    assert!(page.contains("Agents you own. 32 of 32."), "{page}");
    assert!(
        page.contains(r#"<button class="btn primary" type="submit" disabled>Create</button>"#),
        "{page}"
    );
    assert!(
        page.contains("You own 32 of 32 agents. Delete one to create another."),
        "{page}"
    );
}

#[tokio::test]
async fn create_sends_the_name_once_and_goes_back_and_its_refusals_are_banners() {
    let f = fixture().await;
    let (status, location, _) = f
        .agents_post(
            "/agents/create",
            &format!("display_name={}", encoded("Build helper")),
            true,
        )
        .await;
    assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/agents")));
    let creates: Vec<Call> = f.agent_calls().into_iter().filter(|c| c.method == "POST").collect();
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0].body["displayName"], "Build helper");
    assert_eq!(f.gateway.state.lock().unwrap().agents.names(), ["Build helper"]);

    let (status, _, page) = f.agents_post("/agents/create", "display_name=", true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{page}");
    assert!(page.contains("Display name is required."), "{page}");

    for n in 1..MAX_AGENTS_PER_PARENT {
        f.agent(&format!("Agent {n}"), "none");
    }
    let (status, _, page) = f.agents_post("/agents/create", "display_name=One+more", true).await;
    assert_eq!(status, StatusCode::CONFLICT, "{page}");
    assert!(
        page.contains("Limit reached. You already own 32 agents; delete one first."),
        "{page}"
    );
    assert!(
        page.contains(r#"value="One more" disabled"#),
        "the name sent stays: {page}"
    );
}

#[tokio::test]
async fn disable_and_enable_go_back_and_an_operators_suspension_refuses_enable() {
    let f = fixture().await;
    let (id, _) = f.agent("Build helper", "none");
    let (status, location, _) = f.agents_post("/agents/disable", &format!("agent_id={id}"), true).await;
    assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/agents")));
    assert_eq!(
        f.gateway.state.lock().unwrap().agents.suspended_by(&id).as_deref(),
        Some("parent")
    );
    let (status, location, _) = f.agents_post("/agents/enable", &format!("agent_id={id}"), true).await;
    assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/agents")));
    assert_eq!(
        f.gateway.state.lock().unwrap().agents.suspended_by(&id).as_deref(),
        Some("none")
    );

    let (held, _) = f.agent("Review assistant", "operator");
    let (status, _, page) = f.agents_post("/agents/enable", &format!("agent_id={held}"), true).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{page}");
    assert!(
        page.contains("Enable refused: an operator suspended this agent."),
        "{page}"
    );
    assert!(
        page.contains("Agents you own. 2 of 32."),
        "the list is shown under the banner: {page}"
    );

    let (status, _, page) = f
        .agents_post("/agents/disable", "agent_id=00000000-0000-4000-a000-0000000000ff", true)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{page}");
    assert!(page.contains("That agent is not one of yours."), "{page}");
}

#[tokio::test]
async fn delete_needs_the_typed_handle_and_sends_once() {
    let f = fixture().await;
    let (id, handle) = f.agent("Build helper", "none");
    let deletes = |f: &Fixture| {
        f.agent_calls()
            .into_iter()
            .filter(|c| c.path == "/accounts/agents/delete")
            .count()
    };

    let (status, _, page) = f
        .agents_post(
            "/agents/delete",
            &format!("agent_id={id}&confirm_name=Build+helper"),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{page}");
    assert!(
        page.contains(&format!("Type the handle {handle} exactly to delete this agent.")),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"class="panel del-panel open" id="del-{id}""#)),
        "the form stays open: {page}"
    );
    assert!(page.contains(r#"value="Build helper""#), "the typed text stays: {page}");
    assert_eq!(deletes(&f), 0, "a mismatch sends no delete");

    let (status, _, page) = f
        .agents_post(
            "/agents/delete",
            &format!("agent_id=nope&confirm_name={}", encoded(&handle)),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{page}");
    assert_eq!(deletes(&f), 0, "an unknown agent sends no delete");

    let (status, location, _) = f
        .agents_post(
            "/agents/delete",
            &format!("agent_id={id}&confirm_name={}", encoded(&handle)),
            true,
        )
        .await;
    assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/agents")));
    assert_eq!(deletes(&f), 1);
    assert!(f.gateway.state.lock().unwrap().agents.names().is_empty());
}

#[tokio::test]
async fn every_form_without_the_csrf_token_is_refused_before_any_call() {
    let f = fixture().await;
    let (id, handle) = f.agent("Build helper", "parent");
    let forms = [
        ("/agents/create", "display_name=x".to_string()),
        ("/agents/disable", format!("agent_id={id}")),
        ("/agents/enable", format!("agent_id={id}")),
        (
            "/agents/delete",
            format!("agent_id={id}&confirm_name={}", encoded(&handle)),
        ),
    ];
    for (path, form) in forms {
        let (status, _, _) = f.agents_post(path, &form, false).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        let (status, _, _) = f.agents_post(path, &format!("csrf=wrong&{form}"), false).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    assert!(f.agent_calls().is_empty(), "{:?}", f.agent_calls());
}

#[tokio::test]
async fn a_refused_list_is_told_apart_by_its_body() {
    let cases = [
        (
            "an agent cannot own agents",
            "An agent cannot own agents. You are signed in as an agent",
        ),
        (
            "api key policy forbids this operation",
            "Rerun the installer to refresh it",
        ),
        ("something else", "Listing your agents was refused: something else"),
    ];
    for (body, banner) in cases {
        let f = fixture().await;
        f.agent("Build helper", "none");
        f.gateway.state.lock().unwrap().status = Some((StatusCode::FORBIDDEN, body.to_string()));
        let (status, page) = f.page("/agents").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}: {page}");
        assert!(page.contains(banner), "{body}: {page}");
        assert!(
            !page.contains("Rerun the installer") || body.starts_with("api key"),
            "{body}: {page}"
        );
        assert!(
            !page.contains(CREATE_FORM) && !page.contains("Build helper"),
            "no list and no Create: {page}"
        );
        assert!(page.contains("Agents unknown"), "never an empty list: {page}");
    }
}

#[tokio::test]
async fn a_list_the_gateway_refuses_the_session_for_is_the_error_page() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().status = Some((StatusCode::UNAUTHORIZED, String::new()));
    let (status, page) = f.page("/agents").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{page}");
    assert!(!page.contains("Agents unknown"), "{page}");
}

#[test]
fn the_session_command_is_by_id_with_no_quoting() {
    let id = "3f2a9c1e-7b4d-4e6a-9d10-5a8b2c4e6f70";
    let cmd = session_command(id);
    assert_eq!(
        cmd,
        "tracker agent session 3f2a9c1e-7b4d-4e6a-9d10-5a8b2c4e6f70 --profile agent-3f2a9c1e"
    );
    assert!(
        !cmd.contains(['\'', '"', '<', '>', '#']),
        "no quote or redirect character: {cmd}"
    );
    assert_eq!(cmd.split(' ').count(), 6, "space-free arguments: {cmd}");
    assert!(cmd.contains(id), "the id of the row: {cmd}");
}

#[test]
fn an_unauthorized_or_failed_op_is_no_banner() {
    assert!(refusal(&OpError::Unauthorized, "x").is_none() && refusal(&OpError::Failed("x".into()), "x").is_none());
}

/// The module's create refusals the fake does not decide (its byte cap and handle draw, `modules/accounts`
/// `create_agent`) and an unavailable accounts, each a banner over the list with the name kept.
#[tokio::test]
async fn create_refusals_the_fake_does_not_decide_are_banners_over_the_list() {
    let cases = [
        (
            StatusCode::BAD_REQUEST,
            "display name too long",
            "Display name is too long. Shorten the display name and try again.",
        ),
        (
            StatusCode::CONFLICT,
            "display name has no free handle",
            "No free handle: every handle for that display name is taken. Choose a different display name.",
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "accounts unavailable",
            "Creating an agent is unavailable right now. Try again later.",
        ),
    ];
    for (code, body, banner) in cases {
        let f = fixture().await;
        f.agent("Build helper", "none");
        f.gateway.state.lock().unwrap().agents_write_status = Some((code, body.to_string()));
        let (status, _, page) = f.agents_post("/agents/create", "display_name=One+more", true).await;
        assert_eq!(status, code, "{body}: {page}");
        assert!(page.contains(banner), "{body}: {page}");
        assert!(
            page.contains("Agents you own. 1 of 32.") && page.contains("Build helper"),
            "the list is shown: {page}"
        );
        assert!(page.contains(r#"value="One more""#), "the name sent stays: {page}");
        let creates = f.agent_calls().into_iter().filter(|c| c.method == "POST").count();
        assert_eq!(creates, 1, "{body}: the op is sent once");
    }
}

#[tokio::test]
async fn a_form_the_api_key_policy_refuses_says_rerun_the_installer_over_the_list() {
    let f = fixture().await;
    let (id, _) = f.agent("Build helper", "none");
    f.gateway.state.lock().unwrap().agents_write_status = Some((
        StatusCode::FORBIDDEN,
        "api key policy forbids this operation".to_string(),
    ));
    let (status, _, page) = f.agents_post("/agents/disable", &format!("agent_id={id}"), true).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{page}");
    assert!(
        page.contains("Refused by the API-key policy") && page.contains("Rerun the installer to refresh it"),
        "{page}"
    );
    assert!(
        page.contains("Agents you own. 1 of 32.") && page.contains("Build helper"),
        "the list is shown: {page}"
    );
}

/// The delete's own list read is the only one: a refused read is one banner, a not-listed id or a mismatched handle is
/// shown over that same read.
#[tokio::test]
async fn delete_reads_the_list_once_whatever_refuses_it() {
    let lists = |f: &Fixture| {
        f.agent_calls()
            .into_iter()
            .filter(|c| c.method == "GET" && c.path == "/accounts/agents")
            .count()
    };
    let f = fixture().await;
    let (id, handle) = f.agent("Build helper", "none");
    f.gateway.state.lock().unwrap().status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
    let (status, _, page) = f
        .agents_post(
            "/agents/delete",
            &format!("agent_id={id}&confirm_name={}", encoded(&handle)),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{page}");
    assert_eq!(page.matches("unavailable right now").count(), 1, "one banner: {page}");
    assert!(
        page.contains("Deleting the agent is unavailable right now. Try again later."),
        "{page}"
    );
    assert!(page.contains("Agents unknown"), "never an empty list: {page}");
    assert_eq!(lists(&f), 1, "one list call: {:?}", f.agent_calls());
    assert!(
        f.agent_calls().iter().all(|c| c.path != "/accounts/agents/delete"),
        "no delete is sent"
    );

    let f = fixture().await;
    let (id, _) = f.agent("Build helper", "none");
    let (status, _, page) = f
        .agents_post("/agents/delete", "agent_id=nope&confirm_name=x", true)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{page}");
    assert!(
        page.contains("That agent is not one of yours.") && page.contains("Build helper"),
        "{page}"
    );
    let (status, _, page) = f
        .agents_post("/agents/delete", &format!("agent_id={id}&confirm_name=x"), true)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{page}");
    assert!(page.contains("Agents you own. 1 of 32."), "{page}");
    assert_eq!(lists(&f), 2, "one list call per form: {:?}", f.agent_calls());
}
