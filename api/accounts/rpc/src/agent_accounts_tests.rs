//! `AgentAccounts` through the client `remote_factories()` provides, over a live edge to the
//! generated server adapter: the caller's identity and the display name arrive as sent, the
//! summaries or the error status come back as the peer gave them, and the factory contributes
//! every op's route under `/accounts/agents`.

use std::sync::{Arc, Mutex};

use accountsapi::{AgentAccounts, AgentSummary, Session};
use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Identity, Status};

/// An `AgentAccounts` that keeps each caller and display name it is asked and answers `answer`.
struct Served {
    seen: Mutex<Vec<(Option<String>, Option<String>)>>,
    answer: Result<AgentSummary, Error>,
}

#[async_trait]
impl AgentAccounts for Served {
    async fn create_agent(&self, identity: Identity, display_name: String) -> Result<AgentSummary, Error> {
        self.seen
            .lock()
            .unwrap()
            .push((identity.user_id().map(str::to_owned), Some(display_name)));
        self.answer.clone()
    }

    async fn list_agents(&self, identity: Identity) -> Result<Vec<AgentSummary>, Error> {
        self.seen
            .lock()
            .unwrap()
            .push((identity.user_id().map(str::to_owned), None));
        self.answer.clone().map(|a| vec![a])
    }

    async fn disable_agent(&self, identity: Identity, agent_id: String) -> Result<AgentSummary, Error> {
        self.seen.lock().unwrap().push((
            identity.user_id().map(str::to_owned),
            Some(format!("disable {agent_id}")),
        ));
        self.answer.clone()
    }

    async fn enable_agent(&self, identity: Identity, agent_id: String) -> Result<AgentSummary, Error> {
        self.seen.lock().unwrap().push((
            identity.user_id().map(str::to_owned),
            Some(format!("enable {agent_id}")),
        ));
        self.answer.clone()
    }

    async fn delete_agent(&self, identity: Identity, agent_id: String) -> Result<(), Error> {
        self.seen.lock().unwrap().push((
            identity.user_id().map(str::to_owned),
            Some(format!("delete {agent_id}")),
        ));
        self.answer.clone().map(|_| ())
    }

    async fn issue_agent_session(
        &self,
        identity: Identity,
        agent_id: String,
        client_id: String,
    ) -> Result<Session, Error> {
        self.seen.lock().unwrap().push((
            identity.user_id().map(str::to_owned),
            Some(format!("issue {agent_id} {client_id}")),
        ));
        self.answer.clone().map(|a| Session {
            user_id: a.id,
            token: "at".into(),
            refresh_token: "rt".into(),
            access_expires_in_secs: 900,
        })
    }
}

fn served(answer: Result<AgentSummary, Error>) -> Arc<Served> {
    Arc::new(Served {
        seen: Mutex::new(Vec::new()),
        answer,
    })
}

fn summary() -> AgentSummary {
    AgentSummary {
        id: "00000000-0000-4000-8000-000000000001".into(),
        handle: "Bot#0001".into(),
        display_name: "Bot".into(),
        created_at: "2026-12-12T00:00:00Z".into(),
        suspended: true,
        suspended_by: accountsapi::SuspendedBy::Operator,
    }
}

/// The client `remote_factories()` provides under `accounts.agent_accounts`, dialed to `served`
/// through the generated adapter, with the context it contributed to and the running server.
async fn over_edge(served: Arc<Served>) -> (Arc<dyn AgentAccounts>, Context, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    crate::agent_accounts_rpc::register_server(&mut server, served);
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn AgentAccounts>(accountsapi::agent_accounts_rpc::REGISTRY_KEY)
        .expect("remote_factories provides accounts.agent_accounts");
    (client, ctx, running)
}

const PARENT: &str = "00000000-0000-4000-8000-0000000000aa";

#[tokio::test]
async fn create_and_list_round_trip_over_the_edge_with_the_caller() {
    let peer = served(Ok(summary()));
    let (agents, _ctx, running) = over_edge(peer.clone()).await;

    let created = agents.create_agent(Identity::user(PARENT), "Bot".into()).await;
    let listed = agents.list_agents(Identity::user(PARENT)).await;
    running.close();

    assert_eq!(created.unwrap(), summary());
    assert_eq!(listed.unwrap(), vec![summary()]);
    let seen = peer.seen.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![
            (Some(PARENT.to_string()), Some("Bot".to_string())),
            (Some(PARENT.to_string()), None)
        ],
        "the peer receives the caller and the display name as sent"
    );
}

#[tokio::test]
async fn disable_enable_issue_and_delete_carry_the_agent_and_client_over_the_edge() {
    let peer = served(Ok(summary()));
    let (agents, _ctx, running) = over_edge(peer.clone()).await;
    let agent = summary().id;

    let disabled = agents.disable_agent(Identity::user(PARENT), agent.clone()).await;
    let enabled = agents.enable_agent(Identity::user(PARENT), agent.clone()).await;
    let issued = agents
        .issue_agent_session(Identity::user(PARENT), agent.clone(), "dev-game".into())
        .await;
    let deleted = agents.delete_agent(Identity::user(PARENT), agent.clone()).await;
    running.close();

    assert_eq!(disabled.unwrap(), summary());
    assert_eq!(enabled.unwrap(), summary());
    deleted.unwrap();
    let issued = issued.unwrap();
    assert_eq!(
        (
            issued.user_id.as_str(),
            issued.token.as_str(),
            issued.refresh_token.as_str(),
            issued.access_expires_in_secs
        ),
        (agent.as_str(), "at", "rt", 900)
    );
    let seen = peer.seen.lock().unwrap().clone();
    let caller = Some(PARENT.to_string());
    assert_eq!(
        seen,
        vec![
            (caller.clone(), Some(format!("disable {agent}"))),
            (caller.clone(), Some(format!("enable {agent}"))),
            (caller.clone(), Some(format!("issue {agent} dev-game"))),
            (caller, Some(format!("delete {agent}"))),
        ],
        "the peer receives the caller, the agent id and the client id as sent"
    );
}

#[tokio::test]
async fn an_agent_accounts_error_comes_back_with_its_status() {
    for status in [
        Status::Forbidden,
        Status::Unauthorized,
        Status::Conflict,
        Status::Invalid,
    ] {
        let error = Error {
            status,
            msg: "refused".into(),
        };
        let (agents, _ctx, running) = over_edge(served(Err(error))).await;

        let err = agents
            .create_agent(Identity::user(PARENT), "Bot".into())
            .await
            .unwrap_err();
        running.close();
        assert_eq!((err.status, err.msg.as_str()), (status, "refused"));
    }
}

#[tokio::test]
async fn remote_factories_routes_every_op_under_accounts_agents() {
    let (_agents, ctx, running) = over_edge(served(Ok(summary()))).await;
    running.close();

    let ops: Vec<opsapi::Operation> = ctx.contributions(opsapi::SLOT);
    let mut agent_ops: Vec<(String, String, String)> = ops
        .into_iter()
        .filter(|o| o.method.starts_with("accounts.") && o.path.starts_with("/accounts/agents"))
        .map(|o| (o.method, o.verb.to_string(), o.path))
        .collect();
    agent_ops.sort();
    assert_eq!(
        agent_ops,
        vec![
            (
                accountsapi::agent_accounts_rpc::METHOD_CREATE_AGENT.to_string(),
                "POST".to_string(),
                "/accounts/agents".to_string()
            ),
            (
                accountsapi::agent_accounts_rpc::METHOD_DELETE_AGENT.to_string(),
                "POST".to_string(),
                "/accounts/agents/delete".to_string()
            ),
            (
                accountsapi::agent_accounts_rpc::METHOD_DISABLE_AGENT.to_string(),
                "POST".to_string(),
                "/accounts/agents/disable".to_string()
            ),
            (
                accountsapi::agent_accounts_rpc::METHOD_ENABLE_AGENT.to_string(),
                "POST".to_string(),
                "/accounts/agents/enable".to_string()
            ),
            (
                accountsapi::agent_accounts_rpc::METHOD_ISSUE_AGENT_SESSION.to_string(),
                "POST".to_string(),
                "/accounts/agents/session".to_string()
            ),
            (
                accountsapi::agent_accounts_rpc::METHOD_LIST_AGENTS.to_string(),
                "GET".to_string(),
                "/accounts/agents".to_string()
            ),
        ]
    );
}
