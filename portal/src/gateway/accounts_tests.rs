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
    assert_eq!(
        (calls[0].method.as_str(), calls[0].path.as_str()),
        ("GET", "/accounts/agents")
    );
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

    assert!(
        matches!(agents.enable(held).await, Err(OpError::Forbidden(text)) if text == "an operator suspended this agent")
    );
    assert!(matches!(agents.create("").await, Err(OpError::Invalid(_))));
    assert!(matches!(agents.disable("no-such-agent").await, Err(OpError::NotFound)));
    for n in 1..MAX_AGENTS_PER_PARENT {
        agents.create(&format!("Agent{n}")).await.unwrap();
    }
    assert!(matches!(agents.create("OneTooMany").await, Err(OpError::Conflict(_))));
    agents.delete(held).await.unwrap();
    assert!(
        matches!(agents.delete(held).await, Err(OpError::NotFound)),
        "a repeat delete is NotFound"
    );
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
        (
            StatusCode::FORBIDDEN,
            |e| matches!(e, OpError::Forbidden(text) if text == "REASON"),
        ),
        (StatusCode::NOT_FOUND, |e| matches!(e, OpError::NotFound)),
        (
            StatusCode::BAD_REQUEST,
            |e| matches!(e, OpError::Invalid(text) if text == "REASON"),
        ),
        (
            StatusCode::CONFLICT,
            |e| matches!(e, OpError::Conflict(text) if text == "REASON"),
        ),
        (StatusCode::SERVICE_UNAVAILABLE, |e| {
            matches!(e, OpError::Unavailable(_))
        }),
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

#[tokio::test]
async fn profile_sessions_and_pat_ops_send_expected_requests_and_decode_responses() {
    let (gateway, fake) = client(Vec::new()).await;
    {
        let mut state = fake.state.lock().unwrap();
        state.profile.add_session(
            "00000000-0000-4000-a000-000000000001",
            "Lore Portal",
            "authorization_code",
        );
        state
            .profile
            .add_session("00000000-0000-4000-a000-000000000002", "Tracker CLI", "device_code");
    }
    let profile = gateway.profile(BEARER);

    let me = profile.me().await.unwrap();
    assert_eq!(me.user_id, "user-1");
    assert_eq!(me.handle, "aiko.tanaka");
    assert_eq!(me.profile_name, None);
    assert!(!me.show_profile_name);
    assert_eq!(me.identities.len(), 1);

    let updated = profile.update_profile(Some("Aiko Tanaka"), true).await.unwrap();
    assert_eq!(updated.profile_name.as_deref(), Some("Aiko Tanaka"));
    assert!(updated.show_profile_name);
    assert_eq!(profile.me().await.unwrap(), updated);

    let sessions = profile.list_sessions().await.unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].grant_kind, "authorization_code");
    assert!(
        profile
            .revoke_session("00000000-0000-4000-a000-000000000002")
            .await
            .unwrap()
            .revoked
    );
    assert!(
        !profile
            .revoke_session("00000000-0000-4000-a000-000000000002")
            .await
            .unwrap()
            .revoked
    );
    assert_eq!(profile.list_sessions().await.unwrap().len(), 1);

    let created = profile
        .create_pat("ci-read", "read", Some("urc-repo1"), 30, false)
        .await
        .unwrap();
    assert!(created.token.starts_with("lore_pat_"));
    assert_eq!(created.summary.name, "ci-read");
    assert_eq!(created.summary.access, "read");
    assert_eq!(created.summary.resource.as_deref(), Some("urc-repo1"));
    let pats = profile.list_pats().await.unwrap();
    assert_eq!(pats, vec![created.summary.clone()]);
    assert!(profile.revoke_pat(&created.summary.id).await.unwrap().revoked);
    assert!(!profile.revoke_pat(&created.summary.id).await.unwrap().revoked);
    assert!(profile.list_pats().await.unwrap().is_empty());

    let calls: Vec<(String, String, serde_json::Value)> =
        fake.calls().into_iter().map(|c| (c.method, c.path, c.body)).collect();
    assert_eq!(
        calls,
        [
            ("GET".into(), "/accounts/me".into(), serde_json::Value::Null),
            (
                "POST".into(),
                "/accounts/profile".into(),
                json!({ "profile_name": "Aiko Tanaka", "show_profile_name": true })
            ),
            ("GET".into(), "/accounts/me".into(), serde_json::Value::Null),
            ("GET".into(), "/accounts/sessions".into(), serde_json::Value::Null),
            (
                "POST".into(),
                "/accounts/sessions/revoke".into(),
                json!({ "family_id": "00000000-0000-4000-a000-000000000002" })
            ),
            (
                "POST".into(),
                "/accounts/sessions/revoke".into(),
                json!({ "family_id": "00000000-0000-4000-a000-000000000002" })
            ),
            ("GET".into(), "/accounts/sessions".into(), serde_json::Value::Null),
            (
                "POST".into(),
                "/accounts/pats".into(),
                json!({ "name": "ci-read", "access": "read", "resource": "urc-repo1", "expires_in_days": 30, "report": false })
            ),
            ("GET".into(), "/accounts/pats".into(), serde_json::Value::Null),
            (
                "POST".into(),
                "/accounts/pats/revoke".into(),
                json!({ "pat_id": created.summary.id })
            ),
            (
                "POST".into(),
                "/accounts/pats/revoke".into(),
                json!({ "pat_id": created.summary.id })
            ),
            ("GET".into(), "/accounts/pats".into(), serde_json::Value::Null),
        ]
    );
    for call in fake.calls() {
        assert_eq!(call.api_key.as_deref(), Some(API_KEY));
        assert_eq!(call.bearer.as_deref(), Some(format!("Bearer {BEARER}").as_str()));
    }
}

#[tokio::test]
async fn profile_and_pat_validation_errors_map_to_invalid() {
    let (gateway, _) = client(Vec::new()).await;
    let profile = gateway.profile(BEARER);

    assert!(matches!(
        profile.update_profile(Some("bad\nname"), true).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        profile.create_pat("", "read", None, 30, false).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        profile.create_pat("ci", "admin", None, 30, false).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        profile.create_pat("ci", "read", None, 0, false).await,
        Err(OpError::Invalid(_))
    ));
}

async fn every_profile_op(gateway: &Gateway) -> Vec<(&'static str, Result<(), OpError>)> {
    let profile = gateway.profile(BEARER);
    vec![
        ("me", profile.me().await.map(drop)),
        (
            "update_profile",
            profile.update_profile(Some("Aiko"), true).await.map(drop),
        ),
        ("list_sessions", profile.list_sessions().await.map(drop)),
        ("revoke_session", profile.revoke_session("s1").await.map(drop)),
        (
            "create_pat",
            profile.create_pat("ci", "read", None, 30, false).await.map(drop),
        ),
        ("list_pats", profile.list_pats().await.map(drop)),
        ("revoke_pat", profile.revoke_pat("p1").await.map(drop)),
    ]
}

#[tokio::test]
async fn each_refusing_status_and_outage_of_every_profile_op_maps_to_its_error_and_none_is_retried() {
    let cases: [Case; 7] = [
        (StatusCode::UNAUTHORIZED, |e| matches!(e, OpError::Unauthorized)),
        (
            StatusCode::FORBIDDEN,
            |e| matches!(e, OpError::Forbidden(text) if text == "REASON"),
        ),
        (StatusCode::NOT_FOUND, |e| matches!(e, OpError::NotFound)),
        (
            StatusCode::BAD_REQUEST,
            |e| matches!(e, OpError::Invalid(text) if text == "REASON"),
        ),
        (
            StatusCode::CONFLICT,
            |e| matches!(e, OpError::Conflict(text) if text == "REASON"),
        ),
        (StatusCode::SERVICE_UNAVAILABLE, |e| {
            matches!(e, OpError::Unavailable(_))
        }),
        (StatusCode::INTERNAL_SERVER_ERROR, |e| matches!(e, OpError::Failed(_))),
    ];
    let (gateway, fake) = client(Vec::new()).await;
    for (status, expected) in cases {
        fake.state.lock().unwrap().status = Some((status, "REASON".to_string()));
        let answers = every_profile_op(&gateway).await;
        assert_eq!(answers.len(), 7);
        for (op, answer) in answers {
            let error = answer.unwrap_err();
            assert!(expected(&error), "{op} {status}: {error:?}");
            let text = format!("{error} {error:?}");
            assert!(!text.contains(API_KEY) && !text.contains(BEARER), "{text}");
        }
    }
    assert_eq!(
        fake.calls().len(),
        7 * 7,
        "a refused or unavailable profile op is called once, never retried"
    );
}
