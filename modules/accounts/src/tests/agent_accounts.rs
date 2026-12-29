//! `AgentAccounts` against the live database: the summary a parent gets back and lists, the
//! refusals (an agent caller, a suspended parent, the cap, the display name, a foreign agent,
//! an operator's suspension, an ineligible client), no `user.registered` for an agent,
//! disable, enable and agent sessions, and the ops the monolith serves in-process and
//! describes for gateway-svc. A child of `tests` so it reuses that module's live-DB harness.

use std::collections::BTreeMap;

use accountsapi::agent_accounts_rpc::{
    CreateAgentRequest, CreateAgentResponse, ListAgentsResponse, METHOD_CREATE_AGENT, METHOD_LIST_AGENTS,
};
use accountsapi::grant_types::{PASSWORD, REFRESH_TOKEN};
use accountsapi::{
    AgentAccounts as _, AgentSummary, SuspendedBy, ACCOUNT_SUSPENDED, MAX_AGENTS_PER_PARENT, MAX_CLIENT_ID_BYTES,
    MAX_DISPLAY_NAME_BYTES,
};
use opsapi::Status;

use super::after_revocation::age_revocations;
use super::*;
use crate::providers::ProviderConfig;
use crate::service_agents::{AGENT_NOT_FOUND, AGENT_OWNS_NO_AGENTS, AGENT_SESSION_CLIENT};

const OPERATOR: &str = "operator:ops";

async fn parent(svc: &Service, name: &str) -> String {
    svc.register(
        format!("agent-ops-{name}-{}@test.local", suffix()),
        PW.into(),
        name.into(),
        test_client(),
    )
    .await
    .unwrap()
    .user_id
}

/// Deletes `parent_id`'s agents, then the parent (the RESTRICT key refuses the reverse).
async fn cleanup_family(pool: &PgPool, parent_id: &str) {
    let _ = sqlx::query(
        "DELETE FROM accounts.users WHERE id IN \
         (SELECT agent_id FROM accounts.agents WHERE parent_id = $1::uuid)",
    )
    .bind(parent_id)
    .execute(pool)
    .await;
    cleanup_user(pool, parent_id).await;
}

async fn registered_events(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM asyncevents.events WHERE topic = 'user.registered' AND payload->>'user_id' = $1",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn identities(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts.identities WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn revocations(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts.token_revocations WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn suspensions(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts.suspensions WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn families(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts.token_families WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn status<T: std::fmt::Debug>(result: Result<T, Error>) -> (Status, String) {
    let err = result.expect_err("refused");
    (err.status, err.msg)
}

/// A parent creates an agent and lists it with the same summary; the agent is a user with a
/// `Name#1234` handle, no identity and no `user.registered`.
#[tokio::test(flavor = "multi_thread")]
async fn a_parent_creates_and_lists_its_agent() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgOps").await;
    let other = parent(&svc, "AgOpsOther").await;

    let created = svc.create_agent(Identity::user(&pid), "AgOpsBot".into()).await;
    let listed = svc.list_agents(Identity::user(&pid)).await;
    let other_listed = svc.list_agents(Identity::user(&other)).await;
    let (events, ids) = match &created {
        Ok(a) => (registered_events(&pool, &a.id).await, identities(&pool, &a.id).await),
        Err(_) => (-1, -1),
    };
    cleanup_family(&pool, &pid).await;
    cleanup_user(&pool, &other).await;

    let created = created.expect("create_agent");
    assert_eq!(created.display_name, "AgOpsBot");
    assert!(
        created.handle.starts_with("AgOpsBot#") && created.handle.len() == "AgOpsBot#0000".len(),
        "{}",
        created.handle
    );
    assert!(!created.created_at.is_empty() && !created.suspended);
    assert_eq!(created.suspended_by, SuspendedBy::None);
    assert_eq!(listed.unwrap(), vec![created]);
    assert_eq!(
        other_listed.unwrap(),
        Vec::<AgentSummary>::new(),
        "another user lists none of them"
    );
    assert_eq!(
        (events, ids),
        (0, 0),
        "an agent emits no user.registered and holds no identity"
    );
}

/// `SuspendedBy` is on the wire as the lowercase names the CLI and the portal copy.
#[test]
fn suspended_by_wire_names_are_lowercase() {
    let names =
        [SuspendedBy::None, SuspendedBy::Parent, SuspendedBy::Operator].map(|by| serde_json::to_value(by).unwrap());
    assert_eq!(names, ["none", "parent", "operator"].map(serde_json::Value::from));
    let parsed: SuspendedBy = serde_json::from_str("\"operator\"").unwrap();
    assert_eq!(parsed, SuspendedBy::Operator);
}

/// An agent calling either op is Forbidden; a suspended parent cannot create and lists its
/// agents as suspended (held by no suspension of their own); an agent's own suspension shows
/// on that agent only, as an operator's.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_caller_is_forbidden_and_a_suspended_parent_cannot_create() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgOpsSusp").await;
    let first = svc.create_agent(Identity::user(&pid), "AgOpsOne".into()).await.unwrap();
    let second = svc.create_agent(Identity::user(&pid), "AgOpsTwo".into()).await.unwrap();

    let agent_create = svc.create_agent(Identity::user(&first.id), "AgOpsNested".into()).await;
    let agent_list = svc.list_agents(Identity::user(&first.id)).await;
    svc.suspend_user(&first.id, OPERATOR).await.unwrap();
    let one_suspended = svc.list_agents(Identity::user(&pid)).await.unwrap();
    svc.suspend_user(&pid, OPERATOR).await.unwrap();
    let suspended_create = svc.create_agent(Identity::user(&pid), "AgOpsThree".into()).await;
    let all_suspended = svc.list_agents(Identity::user(&pid)).await.unwrap();
    svc.enable_user(&pid).await.unwrap();
    let after_enable = svc.create_agent(Identity::user(&pid), "AgOpsThree".into()).await;
    cleanup_family(&pool, &pid).await;

    let forbidden = (Status::Forbidden, AGENT_OWNS_NO_AGENTS.to_string());
    assert_eq!(status(agent_create), forbidden, "an agent creating an agent");
    assert_eq!(status(agent_list), forbidden, "an agent listing agents");
    let flags = |agents: &[AgentSummary]| {
        agents
            .iter()
            .map(|a| (a.id.clone(), (a.suspended, a.suspended_by)))
            .collect::<BTreeMap<_, _>>()
    };
    let (operator, by_parent_account, live) = (
        (true, SuspendedBy::Operator),
        (true, SuspendedBy::None),
        (false, SuspendedBy::None),
    );
    assert_eq!(
        flags(&one_suspended),
        BTreeMap::from([(first.id.clone(), operator), (second.id.clone(), live)])
    );
    assert_eq!(
        status(suspended_create),
        (Status::Unauthorized, ACCOUNT_SUSPENDED.to_string())
    );
    assert_eq!(
        flags(&all_suspended),
        BTreeMap::from([(first.id, operator), (second.id, by_parent_account)])
    );
    assert!(
        after_enable.is_ok(),
        "enable lets the parent create again: {after_enable:?}"
    );
}

/// The cap is Conflict past MAX_AGENTS_PER_PARENT; a missing or over-cap display name is
/// Invalid and creates nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_cap_and_the_display_name_refuse_a_create() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgOpsCap").await;

    let empty = svc.create_agent(Identity::user(&pid), String::new()).await;
    let long = svc
        .create_agent(Identity::user(&pid), "a".repeat(MAX_DISPLAY_NAME_BYTES + 1))
        .await;
    let at_cap = svc
        .create_agent(Identity::user(&pid), "a".repeat(MAX_DISPLAY_NAME_BYTES))
        .await;
    for i in 1..MAX_AGENTS_PER_PARENT {
        svc.create_agent(Identity::user(&pid), format!("AgOpsCap{i}"))
            .await
            .unwrap();
    }
    let past = svc.create_agent(Identity::user(&pid), "AgOpsCapOver".into()).await;
    let listed = svc.list_agents(Identity::user(&pid)).await.unwrap().len();
    let unknown = svc
        .create_agent(Identity::user("00000000-0000-4000-8000-000000000000"), "AgNone".into())
        .await;
    let anonymous = svc.list_agents(Identity::none()).await;
    cleanup_family(&pool, &pid).await;

    assert_eq!(status(empty), (Status::Invalid, "display name is required".to_string()));
    assert_eq!(status(long), (Status::Invalid, "display name too long".to_string()));
    assert!(at_cap.is_ok(), "a display name at the cap is accepted: {at_cap:?}");
    assert_eq!(status(past), (Status::Conflict, "agent limit reached".to_string()));
    assert_eq!(listed, MAX_AGENTS_PER_PARENT);
    assert_eq!(status(unknown).0, Status::NotFound);
    assert_eq!(status(anonymous).0, Status::Invalid, "no caller identity");
}

/// A display name whose every discriminator is reserved is Conflict, as register answers it,
/// and creates no agent.
#[tokio::test(flavor = "multi_thread")]
async fn an_exhausted_display_name_is_conflict() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgOpsFull").await;
    let name = format!("AgFull{}", suffix());
    sqlx::query(
        "INSERT INTO accounts.handles (display_name_lower, discriminator, user_id) \
         SELECT lower($1), lpad(n::text, 4, '0'), NULL FROM generate_series(0, 9999) n \
         ON CONFLICT (display_name_lower, discriminator) DO NOTHING",
    )
    .bind(&name)
    .execute(&pool)
    .await
    .unwrap();

    let created = svc.create_agent(Identity::user(&pid), name.clone()).await;
    let listed = svc.list_agents(Identity::user(&pid)).await.unwrap().len();
    cleanup_family(&pool, &pid).await;
    sqlx::query("DELETE FROM accounts.handles WHERE display_name_lower = lower($1)")
        .bind(&name)
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(
        status(created),
        (Status::Conflict, "display name has no free handle".to_string())
    );
    assert_eq!(listed, 0, "the refused create leaves no agent");
}

/// The monolith serves both ops in-process (`ops::register_user_ops`, the LOCAL_SLOT the
/// gateway's LocalBackend invokes) and `init` describes them, so gateway-svc's describe pass
/// routes them to accounts-svc.
#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_serves_and_describes_both_ops() {
    let Some(pool) = test_pool().await else { return };
    let (_wired_ctx, minter) = wired(&pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let accounts = Accounts::with_signing_kek(dev_kek());
    accounts.register(&ctx).unwrap();
    let providers = ProviderConfig::from_vars(&BTreeMap::new()).unwrap();
    accounts
        .init_with(
            &ctx,
            providers,
            false,
            Vec::new(),
            accountsapi::DEFAULT_OIDC_ISSUER,
            None,
        )
        .unwrap();
    let pid = parent(&minter, "AgOpsLocal").await;

    let local: Vec<opsapi::LocalOp> = ctx.contributions(opsapi::LOCAL_SLOT);
    let invoke = |method: &str| local.iter().find(|op| op.method == method).map(|op| op.invoke.clone());
    let create = invoke(METHOD_CREATE_AGENT).expect("createAgent is in LOCAL_SLOT");
    let list = invoke(METHOD_LIST_AGENTS).expect("listAgents is in LOCAL_SLOT");
    let body = serde_json::to_vec(&CreateAgentRequest {
        display_name: "AgOpsLocalBot".into(),
    })
    .unwrap();
    let created = create(Identity::user(&pid), body).await;
    let listed = list(Identity::user(&pid), b"{}".to_vec()).await;
    cleanup_family(&pool, &pid).await;

    let created: CreateAgentResponse = serde_json::from_slice(&created.unwrap()).unwrap();
    assert_eq!(created.status, Status::Ok, "{}", created.err);
    let created: AgentSummary = serde_json::from_value(created.value).unwrap();
    let listed: ListAgentsResponse = serde_json::from_slice(&listed.unwrap()).unwrap();
    let listed: Vec<AgentSummary> = serde_json::from_value(listed.value).unwrap();
    assert_eq!(listed, vec![created]);

    let described: Vec<opsapi::DescribeManifest> = ctx.contributions(opsapi::DESCRIBE_SLOT);
    let mut routes: Vec<(String, String, String)> = described
        .into_iter()
        .flat_map(|m| m.ops)
        .filter(|op| op.method == METHOD_CREATE_AGENT || op.method == METHOD_LIST_AGENTS)
        .map(|op| (op.method, op.verb, op.path))
        .collect();
    routes.sort();
    assert_eq!(
        routes,
        vec![
            (
                METHOD_CREATE_AGENT.to_string(),
                "POST".to_string(),
                "/accounts/agents".to_string()
            ),
            (
                METHOD_LIST_AGENTS.to_string(),
                "GET".to_string(),
                "/accounts/agents".to_string()
            ),
        ]
    );
}

/// A parent issues independent sessions for its agent; disable cuts the agent once (a repeat
/// writes no second revocation) and refuses its sessions; enable lets it mint again.
#[tokio::test(flavor = "multi_thread")]
async fn disable_cuts_an_agent_once_and_enable_lets_it_mint_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgOpsDis").await;
    let client = insert_client(&pool, &[REFRESH_TOKEN]).await;
    let agent = svc
        .create_agent(Identity::user(&pid), "AgOpsDisBot".into())
        .await
        .unwrap();
    let issue = || svc.issue_agent_session(Identity::user(&pid), agent.id.clone(), client.clone());

    let first = issue().await;
    let disabled = svc.disable_agent(Identity::user(&pid), agent.id.clone()).await;
    let after_disable = revocations(&pool, &agent.id).await;
    let again = svc.disable_agent(Identity::user(&pid), agent.id.clone()).await;
    let after_repeat = revocations(&pool, &agent.id).await;
    let refused = issue().await;
    let listed = svc.list_agents(Identity::user(&pid)).await.unwrap();
    let enabled = svc.enable_agent(Identity::user(&pid), agent.id.clone()).await;
    let second = issue().await;
    let enabled_again = svc.enable_agent(Identity::user(&pid), agent.id.clone()).await;
    let family_count = families(&pool, &agent.id).await;
    cleanup_family(&pool, &pid).await;
    delete_client(&pool, &client).await;

    let first = first.expect("issue");
    let second = second.expect("issue after enable");
    assert_eq!(
        (first.user_id.as_str(), second.user_id.as_str()),
        (agent.id.as_str(), agent.id.as_str())
    );
    assert!(
        !first.token.is_empty() && !first.refresh_token.is_empty(),
        "the client lists refresh_token"
    );
    assert_ne!(first.refresh_token, second.refresh_token);
    assert_eq!(
        family_count, 2,
        "each issue is its own family; the refused one wrote none"
    );
    let by = |s: AgentSummary| (s.suspended, s.suspended_by);
    assert_eq!(
        (by(disabled.unwrap()), by(again.unwrap())),
        ((true, SuspendedBy::Parent), (true, SuspendedBy::Parent))
    );
    assert!(after_disable >= 1, "disable writes the agent's revocation");
    assert_eq!(
        after_repeat, after_disable,
        "a repeat disable writes no second revocation"
    );
    assert_eq!(status(refused), (Status::Unauthorized, ACCOUNT_SUSPENDED.to_string()));
    assert_eq!(
        listed.into_iter().map(by).collect::<Vec<_>>(),
        vec![(true, SuspendedBy::Parent)]
    );
    assert_eq!(
        (by(enabled.unwrap()), by(enabled_again.unwrap())),
        ((false, SuspendedBy::None), (false, SuspendedBy::None))
    );
}

/// An operator's suspension of an agent is Forbidden to its parent's enable and kept by its
/// disable; a suspended parent can neither enable an agent nor issue it a session.
#[tokio::test(flavor = "multi_thread")]
async fn enable_refuses_an_operator_suspension_and_a_suspended_parent() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgOpsEn").await;
    let client = insert_client(&pool, &[REFRESH_TOKEN]).await;
    let by_operator = svc
        .create_agent(Identity::user(&pid), "AgOpsEnOp".into())
        .await
        .unwrap();
    let by_parent = svc
        .create_agent(Identity::user(&pid), "AgOpsEnPa".into())
        .await
        .unwrap();
    let live = svc
        .create_agent(Identity::user(&pid), "AgOpsEnLive".into())
        .await
        .unwrap();

    svc.suspend_user(&by_operator.id, OPERATOR).await.unwrap();
    let operator_enable = svc.enable_agent(Identity::user(&pid), by_operator.id.clone()).await;
    let parent_disable = svc.disable_agent(Identity::user(&pid), by_operator.id.clone()).await;
    let operator_enable_again = svc.enable_agent(Identity::user(&pid), by_operator.id.clone()).await;
    svc.disable_agent(Identity::user(&pid), by_parent.id.clone())
        .await
        .unwrap();
    let listed = svc.list_agents(Identity::user(&pid)).await.unwrap();
    svc.suspend_user(&pid, OPERATOR).await.unwrap();
    let suspended_enable = svc.enable_agent(Identity::user(&pid), by_parent.id.clone()).await;
    let suspended_issue = svc
        .issue_agent_session(Identity::user(&pid), live.id.clone(), client.clone())
        .await;
    let live_families = families(&pool, &live.id).await;
    svc.enable_user(&pid).await.unwrap();
    age_revocations(&pool, &pid, accountsapi::TOKEN_STATE_MAX_AGE).await;
    let enabled = svc.enable_agent(Identity::user(&pid), by_parent.id.clone()).await;
    let live_issue = svc
        .issue_agent_session(Identity::user(&pid), live.id.clone(), client.clone())
        .await;
    cleanup_family(&pool, &pid).await;
    delete_client(&pool, &client).await;

    let operator = (Status::Forbidden, "an operator suspended this agent".to_string());
    assert_eq!(status(operator_enable), operator);
    let parent_disable = parent_disable.unwrap();
    assert_eq!(
        (parent_disable.suspended, parent_disable.suspended_by),
        (true, SuspendedBy::Operator),
        "a parent's disable leaves the operator's suspension"
    );
    let listed: BTreeMap<_, _> = listed
        .into_iter()
        .map(|a| (a.id, (a.suspended, a.suspended_by)))
        .collect();
    let expected = [
        (by_operator.id.clone(), (true, SuspendedBy::Operator)),
        (by_parent.id.clone(), (true, SuspendedBy::Parent)),
        (live.id.clone(), (false, SuspendedBy::None)),
    ];
    assert_eq!(
        listed,
        BTreeMap::from(expected),
        "the list names who holds each suspension"
    );
    assert_eq!(
        status(operator_enable_again),
        operator,
        "the operator's suspension survives the parent's disable"
    );
    let suspended = (Status::Unauthorized, ACCOUNT_SUSPENDED.to_string());
    assert_eq!(status(suspended_enable), suspended);
    assert_eq!(
        status(suspended_issue),
        suspended,
        "a suspended parent's agent mints nothing"
    );
    assert_eq!(live_families, 0);
    let enabled = enabled.unwrap();
    assert_eq!((enabled.suspended, enabled.suspended_by), (false, SuspendedBy::None));
    assert!(live_issue.is_ok(), "{live_issue:?}");
}

/// Another user's agent and a malformed id are NotFound on every op, an agent caller is
/// Forbidden, and a client that is unknown, over the cap, lacks refresh_token or is
/// confidential is Invalid; none of them mints a family.
#[tokio::test(flavor = "multi_thread")]
async fn agent_ops_refuse_a_foreign_agent_an_agent_caller_and_an_ineligible_client() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgOpsRef").await;
    let other = parent(&svc, "AgOpsRefOther").await;
    let client = insert_client(&pool, &[REFRESH_TOKEN]).await;
    let no_refresh = insert_client(&pool, &[PASSWORD]).await;
    let confidential = insert_client(&pool, &[REFRESH_TOKEN]).await;
    sqlx::query("UPDATE accounts.oidc_clients SET secret_digest = 'digest' WHERE client_id = $1")
        .bind(&confidential)
        .execute(&pool)
        .await
        .unwrap();
    let agent = svc
        .create_agent(Identity::user(&pid), "AgOpsRefBot".into())
        .await
        .unwrap();

    let mut not_found = Vec::new();
    for id in [agent.id.clone(), "not-a-uuid".to_string()] {
        let caller = if id == agent.id { other.clone() } else { pid.clone() };
        not_found.push(status(svc.disable_agent(Identity::user(&caller), id.clone()).await));
        not_found.push(status(svc.enable_agent(Identity::user(&caller), id.clone()).await));
        not_found.push(status(
            svc.issue_agent_session(Identity::user(&caller), id, client.clone())
                .await,
        ));
    }
    let foreign_writes = (suspensions(&pool, &agent.id).await, revocations(&pool, &agent.id).await);
    svc.disable_agent(Identity::user(&pid), agent.id.clone()).await.unwrap();
    let disabled = (suspensions(&pool, &agent.id).await, revocations(&pool, &agent.id).await);
    let foreign_enable = status(svc.enable_agent(Identity::user(&other), agent.id.clone()).await);
    let after_foreign_enable = (suspensions(&pool, &agent.id).await, revocations(&pool, &agent.id).await);
    svc.enable_agent(Identity::user(&pid), agent.id.clone()).await.unwrap();
    let agent_caller = svc
        .issue_agent_session(Identity::user(&agent.id), agent.id.clone(), client.clone())
        .await;
    let agent_disable = svc.disable_agent(Identity::user(&agent.id), agent.id.clone()).await;
    let issue = |client_id: String| svc.issue_agent_session(Identity::user(&pid), agent.id.clone(), client_id);
    let mut invalid = Vec::new();
    for client_id in [
        format!("t-none-{}", suffix()),
        "a".repeat(MAX_CLIENT_ID_BYTES + 1),
        no_refresh.clone(),
        confidential.clone(),
    ] {
        invalid.push(status(issue(client_id).await));
    }
    let anonymous = svc
        .issue_agent_session(Identity::none(), agent.id.clone(), client.clone())
        .await;
    let family_count = families(&pool, &agent.id).await;
    let suspended = svc.list_agents(Identity::user(&pid)).await.unwrap()[0].suspended;
    cleanup_family(&pool, &pid).await;
    cleanup_user(&pool, &other).await;
    for c in [&client, &no_refresh, &confidential] {
        delete_client(&pool, c).await;
    }

    let missing = (Status::NotFound, AGENT_NOT_FOUND.to_string());
    assert_eq!(not_found, vec![missing.clone(); 6]);
    assert_eq!(
        foreign_writes,
        (0, 0),
        "another user's disable wrote a suspension or a revocation"
    );
    assert_eq!(foreign_enable, missing);
    assert_eq!(
        after_foreign_enable, disabled,
        "another user's enable lifted the parent's suspension"
    );
    let forbidden = (Status::Forbidden, AGENT_OWNS_NO_AGENTS.to_string());
    assert_eq!(status(agent_caller), forbidden);
    assert_eq!(status(agent_disable), forbidden);
    assert_eq!(invalid, vec![(Status::Invalid, AGENT_SESSION_CLIENT.to_string()); 4]);
    assert_eq!(status(anonymous).0, Status::Invalid, "no caller identity");
    assert_eq!(family_count, 0, "no refused issue mints a family");
    assert!(!suspended, "another user's disable left the agent alone");
}
