//! `AgentAccounts` (create and list) against the live database: the summary a parent gets
//! back and lists, the refusals (an agent caller, a suspended parent, the cap, the display
//! name), no `user.registered` for an agent, and the ops the monolith serves in-process and
//! describes for gateway-svc. A child of `tests` so it reuses that module's live-DB harness.

use std::collections::BTreeMap;

use accountsapi::agent_accounts_rpc::{
    CreateAgentRequest, CreateAgentResponse, ListAgentsResponse, METHOD_CREATE_AGENT, METHOD_LIST_AGENTS,
};
use accountsapi::{AgentAccounts as _, AgentSummary, ACCOUNT_SUSPENDED, MAX_AGENTS_PER_PARENT, MAX_DISPLAY_NAME_BYTES};
use opsapi::Status;

use super::*;
use crate::providers::ProviderConfig;

const OPERATOR: &str = "operator:ops";

async fn parent(svc: &Service, name: &str) -> String {
    svc.register(format!("agent-ops-{name}-{}@test.local", suffix()), "pw".into(), name.into(), test_client())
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
    assert!(created.handle.starts_with("AgOpsBot#") && created.handle.len() == "AgOpsBot#0000".len(), "{}", created.handle);
    assert!(!created.created_at.is_empty() && !created.suspended);
    assert_eq!(listed.unwrap(), vec![created]);
    assert_eq!(other_listed.unwrap(), Vec::<AgentSummary>::new(), "another user lists none of them");
    assert_eq!((events, ids), (0, 0), "an agent emits no user.registered and holds no identity");
}

/// An agent calling either op is Forbidden; a suspended parent cannot create and lists its
/// agents as suspended; an agent's own suspension shows on that agent only.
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
    let flags = |agents: &[AgentSummary]| agents.iter().map(|a| (a.id.clone(), a.suspended)).collect::<BTreeMap<_, _>>();
    assert_eq!(flags(&one_suspended), BTreeMap::from([(first.id.clone(), true), (second.id.clone(), false)]));
    assert_eq!(status(suspended_create), (Status::Unauthorized, ACCOUNT_SUSPENDED.to_string()));
    assert_eq!(flags(&all_suspended), BTreeMap::from([(first.id, true), (second.id, true)]));
    assert!(after_enable.is_ok(), "enable lets the parent create again: {after_enable:?}");
}

/// The cap is Conflict past MAX_AGENTS_PER_PARENT; a missing or over-cap display name is
/// Invalid and creates nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_cap_and_the_display_name_refuse_a_create() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = parent(&svc, "AgOpsCap").await;

    let empty = svc.create_agent(Identity::user(&pid), String::new()).await;
    let long = svc.create_agent(Identity::user(&pid), "a".repeat(MAX_DISPLAY_NAME_BYTES + 1)).await;
    let at_cap = svc.create_agent(Identity::user(&pid), "a".repeat(MAX_DISPLAY_NAME_BYTES)).await;
    for i in 1..MAX_AGENTS_PER_PARENT {
        svc.create_agent(Identity::user(&pid), format!("AgOpsCap{i}")).await.unwrap();
    }
    let past = svc.create_agent(Identity::user(&pid), "AgOpsCapOver".into()).await;
    let listed = svc.list_agents(Identity::user(&pid)).await.unwrap().len();
    let unknown = svc.create_agent(Identity::user("00000000-0000-4000-8000-000000000000"), "AgNone".into()).await;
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

    assert_eq!(status(created), (Status::Conflict, "display name has no free handle".to_string()));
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
    accounts.init_with(&ctx, providers, false, Vec::new(), accountsapi::DEFAULT_OIDC_ISSUER).unwrap();
    let pid = parent(&minter, "AgOpsLocal").await;

    let local: Vec<opsapi::LocalOp> = ctx.contributions(opsapi::LOCAL_SLOT);
    let invoke = |method: &str| local.iter().find(|op| op.method == method).map(|op| op.invoke.clone());
    let create = invoke(METHOD_CREATE_AGENT).expect("createAgent is in LOCAL_SLOT");
    let list = invoke(METHOD_LIST_AGENTS).expect("listAgents is in LOCAL_SLOT");
    let body = serde_json::to_vec(&CreateAgentRequest { display_name: "AgOpsLocalBot".into() }).unwrap();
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
            (METHOD_CREATE_AGENT.to_string(), "POST".to_string(), "/accounts/agents".to_string()),
            (METHOD_LIST_AGENTS.to_string(), "GET".to_string(), "/accounts/agents".to_string()),
        ]
    );
}
