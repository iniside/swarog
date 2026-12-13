use axum::http::StatusCode;
use serde_json::json;

use super::{AgentSummary, SuspendedBy, MAX_AGENTS_PER_PARENT};
use crate::gateway::tests::{client, Case, API_KEY, BEARER};
use crate::gateway::{Gateway, OpError};

#[tokio::test]
async fn the_list_is_a_get_with_the_key_and_the_bearer_and_no_body() {
    let (gateway, fake) = client(Vec::new()).await;
    let added = fake.state.lock().unwrap().agents.add("Builder", "operator");

    let agents = gateway.agents(BEARER).list().await.unwrap();

    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].id, added["id"]);
    assert_eq!(agents[0].handle, added["handle"]);
    assert!(agents[0].suspended);
    assert_eq!(agents[0].suspended_by, SuspendedBy::Operator);
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!((calls[0].method.as_str(), calls[0].path.as_str()), ("GET", "/accounts/agents"));
    assert_eq!(calls[0].api_key.as_deref(), Some(API_KEY));
    assert_eq!(calls[0].bearer.as_deref(), Some(format!("Bearer {BEARER}").as_str()));
    assert_eq!(calls[0].body, serde_json::Value::Null, "a GET carries no body");
}

#[tokio::test]
async fn each_write_sends_its_path_and_body_as_the_user_and_the_next_list_shows_it() {
    let (gateway, fake) = client(Vec::new()).await;
    let agents = gateway.agents(BEARER);

    let created = agents.create("Builder").await.unwrap();
    assert_eq!(created.display_name, "Builder");
    assert!(!created.suspended);
    let disabled = agents.disable(&created.id).await.unwrap();
    assert_eq!((disabled.suspended, disabled.suspended_by), (true, SuspendedBy::Parent));
    assert_eq!(agents.list().await.unwrap(), [disabled]);
    let enabled = agents.enable(&created.id).await.unwrap();
    assert_eq!((enabled.suspended, enabled.suspended_by), (false, SuspendedBy::None));
    agents.delete(&created.id).await.unwrap();
    assert!(agents.list().await.unwrap().is_empty());

    let sent: Vec<(String, serde_json::Value)> = fake.calls().into_iter().map(|c| (c.path, c.body)).collect();
    let id = json!({ "agentId": created.id });
    assert_eq!(
        sent,
        [
            ("/accounts/agents".to_string(), json!({ "displayName": "Builder" })),
            ("/accounts/agents/disable".to_string(), id.clone()),
            ("/accounts/agents".to_string(), serde_json::Value::Null),
            ("/accounts/agents/enable".to_string(), id.clone()),
            ("/accounts/agents/delete".to_string(), id),
            ("/accounts/agents".to_string(), serde_json::Value::Null),
        ]
    );
    for call in fake.calls() {
        assert_eq!(call.api_key.as_deref(), Some(API_KEY));
        assert_eq!(call.bearer.as_deref(), Some(format!("Bearer {BEARER}").as_str()));
    }
}

#[tokio::test]
async fn the_ops_answer_the_rules_the_fake_keeps_as_their_errors() {
    let (gateway, fake) = client(Vec::new()).await;
    let agents = gateway.agents(BEARER);
    let held = fake.state.lock().unwrap().agents.add("Held", "operator");
    let held = held["id"].as_str().unwrap();

    assert!(matches!(agents.enable(held).await, Err(OpError::Forbidden(text)) if text == "an operator suspended this agent"));
    assert!(matches!(agents.create("").await, Err(OpError::Invalid(_))));
    assert!(matches!(agents.disable("no-such-agent").await, Err(OpError::NotFound)));
    for n in 1..MAX_AGENTS_PER_PARENT {
        agents.create(&format!("Agent{n}")).await.unwrap();
    }
    assert!(matches!(agents.create("OneTooMany").await, Err(OpError::Conflict(_))));
    agents.delete(held).await.unwrap();
    assert!(matches!(agents.delete(held).await, Err(OpError::NotFound)), "a repeat delete is NotFound");
}

#[test]
fn a_summary_without_suspended_by_reads_as_none() {
    let summary: AgentSummary = serde_json::from_value(json!({
        "id": "a", "handle": "A#1234", "display_name": "A", "created_at": "2026-12-13T00:00:00Z", "suspended": true,
    }))
    .unwrap();
    assert_eq!(summary.suspended_by, SuspendedBy::None);
}

/// Each agent op called once, its answer dropped.
async fn every_agent_op(gateway: &Gateway) -> Vec<(&'static str, Result<(), OpError>)> {
    let agents = gateway.agents(BEARER);
    vec![
        ("list", agents.list().await.map(drop)),
        ("create", agents.create("Builder").await.map(drop)),
        ("disable", agents.disable("a").await.map(drop)),
        ("enable", agents.enable("a").await.map(drop)),
        ("delete", agents.delete("a").await),
    ]
}

#[tokio::test]
async fn each_refusing_status_of_every_agent_op_is_its_error_and_none_is_retried() {
    let cases: [Case; 7] = [
        (StatusCode::UNAUTHORIZED, |e| matches!(e, OpError::Unauthorized)),
        (StatusCode::FORBIDDEN, |e| matches!(e, OpError::Forbidden(text) if text == "REASON")),
        (StatusCode::NOT_FOUND, |e| matches!(e, OpError::NotFound)),
        (StatusCode::BAD_REQUEST, |e| matches!(e, OpError::Invalid(text) if text == "REASON")),
        (StatusCode::CONFLICT, |e| matches!(e, OpError::Conflict(text) if text == "REASON")),
        (StatusCode::SERVICE_UNAVAILABLE, |e| matches!(e, OpError::Unavailable(_))),
        (StatusCode::INTERNAL_SERVER_ERROR, |e| matches!(e, OpError::Failed(_))),
    ];
    let (gateway, fake) = client(Vec::new()).await;
    for (status, expected) in cases {
        fake.state.lock().unwrap().status = Some((status, "REASON".to_string()));
        let answers = every_agent_op(&gateway).await;
        assert_eq!(answers.len(), 5);
        for (op, answer) in answers {
            let error = answer.unwrap_err();
            assert!(expected(&error), "{op} {status}: {error:?}");
            let text = format!("{error} {error:?}");
            assert!(!text.contains(API_KEY) && !text.contains(BEARER), "{text}");
        }
    }
    assert_eq!(fake.calls().len(), 7 * 5, "a refused op is called once, never retried");
}
