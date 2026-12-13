//! The agent account ops (`api/accounts/api/src/lib.rs`, `accounts.AgentAccounts`) as the signed-in user, on
//! [`Gateway`]'s call path: `listAgents`, `createAgent`, `disableAgent`, `enableAgent` and `deleteAgent`. There is
//! no `issueAgentSession`: the portal never issues a session, and its policy has none. None is retried.

use serde::Deserialize;

use super::{Gateway, Method, OpError};

/// `accountsapi::MAX_AGENTS_PER_PARENT`: the most agents one user owns.
pub(crate) const MAX_AGENTS_PER_PARENT: usize = 32;

/// One op the portal calls: wire name, HTTP method and gateway path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) wire: &'static str,
    pub(crate) method: Method,
    pub(crate) path: &'static str,
}

/// Every agent op the portal calls; `tools/apikeysctl` reads this table as text against the contract's bindings,
/// so each entry stays one `Route { .. }` literal on its own line.
pub(crate) const ROUTES: &[Route] = &[
    Route { wire: "accounts.listAgents", method: Method::Get, path: "/accounts/agents" },
    Route { wire: "accounts.createAgent", method: Method::Post, path: "/accounts/agents" },
    Route { wire: "accounts.disableAgent", method: Method::Post, path: "/accounts/agents/disable" },
    Route { wire: "accounts.enableAgent", method: Method::Post, path: "/accounts/agents/enable" },
    Route { wire: "accounts.deleteAgent", method: Method::Post, path: "/accounts/agents/delete" },
];

fn route(wire: &str) -> &'static Route {
    ROUTES.iter().find(|route| route.wire == wire).unwrap_or_else(|| panic!("portal: no route for {wire}"))
}

impl Route {
    /// The path relative to the gateway's base URL.
    fn relative(&self) -> &'static str {
        self.path.trim_start_matches('/')
    }
}

/// One agent account as its parent sees it (`accountsapi::AgentSummary`): `suspended` is its own suspension or its
/// parent's, and `suspended_by` who holds its own; an agent held only by its parent's suspension is `suspended`
/// with `suspended_by` [`SuspendedBy::None`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct AgentSummary {
    pub(crate) id: String,
    /// The agent's `Name#1234` handle.
    pub(crate) handle: String,
    pub(crate) display_name: String,
    /// RFC3339.
    pub(crate) created_at: String,
    pub(crate) suspended: bool,
    #[serde(default)]
    pub(crate) suspended_by: SuspendedBy,
}

/// `accountsapi::SuspendedBy` as sent: who holds an agent's own suspension.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SuspendedBy {
    #[default]
    None,
    /// Its parent disabled it; `enableAgent` lifts it.
    Parent,
    /// An operator suspended it; the parent's `enableAgent` is Forbidden.
    Operator,
}

/// The agent account ops as the user whose access token is `bearer`.
pub(crate) struct Agents<'a> {
    gateway: &'a Gateway,
    bearer: &'a str,
}

impl Gateway {
    /// The agent account ops as the user whose access token is `bearer`.
    pub(crate) fn agents<'a>(&'a self, bearer: &'a str) -> Agents<'a> {
        Agents { gateway: self, bearer }
    }
}

impl Agents<'_> {
    /// The caller's agents, ordered by id (`accounts.listAgents`).
    pub(crate) async fn list(&self) -> Result<Vec<AgentSummary>, OpError> {
        let route = route("accounts.listAgents");
        self.gateway.fetch(route.method, route.relative(), Some(self.bearer), None).await
    }

    /// Creates an agent named `display_name` (`accounts.createAgent`): Invalid for a bad name, Conflict at
    /// [`MAX_AGENTS_PER_PARENT`] or with no free handle.
    pub(crate) async fn create(&self, display_name: &str) -> Result<AgentSummary, OpError> {
        let body = serde_json::json!({ "displayName": display_name });
        self.write("accounts.createAgent", &body).await
    }

    /// Disables the caller's agent `agent_id` (`accounts.disableAgent`); one already suspended is left as it is.
    pub(crate) async fn disable(&self, agent_id: &str) -> Result<AgentSummary, OpError> {
        self.write("accounts.disableAgent", &serde_json::json!({ "agentId": agent_id })).await
    }

    /// Lifts the caller's own suspension of agent `agent_id` (`accounts.enableAgent`); Forbidden when an operator
    /// suspended it.
    pub(crate) async fn enable(&self, agent_id: &str) -> Result<AgentSummary, OpError> {
        self.write("accounts.enableAgent", &serde_json::json!({ "agentId": agent_id })).await
    }

    /// Deletes the caller's agent `agent_id` (`accounts.deleteAgent`); a repeat is NotFound.
    pub(crate) async fn delete(&self, agent_id: &str) -> Result<(), OpError> {
        let route = route("accounts.deleteAgent");
        let body = serde_json::json!({ "agentId": agent_id });
        self.gateway.request(route.method, route.relative(), Some(self.bearer), Some(&body)).await.map(drop)
    }

    async fn write(&self, wire: &str, body: &serde_json::Value) -> Result<AgentSummary, OpError> {
        let route = route(wire);
        self.gateway.fetch(route.method, route.relative(), Some(self.bearer), Some(body)).await
    }
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
