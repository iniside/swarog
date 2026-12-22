//! The account ops (`api/accounts/api/src/lib.rs`, `accounts.Auth::me`, `accounts.Profile`, and
//! `accounts.AgentAccounts`) as the signed-in user, on [`Gateway`]'s call path. There is no `issueAgentSession`: the
//! portal never issues a session, and its policy has none. None is retried.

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

/// Every accounts op the portal calls; `tools/apikeysctl` reads this table as text against the contract's bindings,
/// so each entry stays one `Route { .. }` literal on its own line.
#[rustfmt::skip]
pub(crate) const ROUTES: &[Route] = &[
    Route { wire: "accounts.me", method: Method::Get, path: "/accounts/me" },
    Route { wire: "accounts.updateProfile", method: Method::Post, path: "/accounts/profile" },
    Route { wire: "accounts.listSessions", method: Method::Get, path: "/accounts/sessions" },
    Route { wire: "accounts.revokeSession", method: Method::Post, path: "/accounts/sessions/revoke" },
    Route { wire: "accounts.createPat", method: Method::Post, path: "/accounts/pats" },
    Route { wire: "accounts.listPats", method: Method::Get, path: "/accounts/pats" },
    Route { wire: "accounts.revokePat", method: Method::Post, path: "/accounts/pats/revoke" },
    Route { wire: "accounts.listAgents", method: Method::Get, path: "/accounts/agents" },
    Route { wire: "accounts.createAgent", method: Method::Post, path: "/accounts/agents" },
    Route { wire: "accounts.disableAgent", method: Method::Post, path: "/accounts/agents/disable" },
    Route { wire: "accounts.enableAgent", method: Method::Post, path: "/accounts/agents/enable" },
    Route { wire: "accounts.deleteAgent", method: Method::Post, path: "/accounts/agents/delete" },
];

fn route(wire: &str) -> &'static Route {
    ROUTES
        .iter()
        .find(|route| route.wire == wire)
        .unwrap_or_else(|| panic!("portal: no route for {wire}"))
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
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), None)
            .await
    }

    /// Creates an agent named `display_name` (`accounts.createAgent`): Invalid for a bad name, Conflict at
    /// [`MAX_AGENTS_PER_PARENT`] or with no free handle.
    pub(crate) async fn create(&self, display_name: &str) -> Result<AgentSummary, OpError> {
        let body = serde_json::json!({ "displayName": display_name });
        self.write("accounts.createAgent", &body).await
    }

    /// Disables the caller's agent `agent_id` (`accounts.disableAgent`); one already suspended is left as it is.
    pub(crate) async fn disable(&self, agent_id: &str) -> Result<AgentSummary, OpError> {
        self.write("accounts.disableAgent", &serde_json::json!({ "agentId": agent_id }))
            .await
    }

    /// Lifts the caller's own suspension of agent `agent_id` (`accounts.enableAgent`); Forbidden when an operator
    /// suspended it.
    pub(crate) async fn enable(&self, agent_id: &str) -> Result<AgentSummary, OpError> {
        self.write("accounts.enableAgent", &serde_json::json!({ "agentId": agent_id }))
            .await
    }

    /// Deletes the caller's agent `agent_id` (`accounts.deleteAgent`); a repeat is NotFound.
    pub(crate) async fn delete(&self, agent_id: &str) -> Result<(), OpError> {
        let route = route("accounts.deleteAgent");
        let body = serde_json::json!({ "agentId": agent_id });
        self.gateway
            .request(route.method, route.relative(), Some(self.bearer), Some(&body))
            .await
            .map(drop)
    }

    async fn write(&self, wire: &str, body: &serde_json::Value) -> Result<AgentSummary, OpError> {
        let route = route(wire);
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), Some(body))
            .await
    }
}

/// An external identity linked to the user (`accountsapi::IdentityRef`).
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct IdentityRef {
    pub(crate) provider: String,
    pub(crate) subject: String,
}

/// The caller's own account view (`accountsapi::MeView`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MeView {
    pub(crate) user_id: String,
    #[allow(dead_code)]
    pub(crate) display_name: String,
    pub(crate) handle: String,
    #[serde(default)]
    pub(crate) profile_name: Option<String>,
    #[serde(default)]
    pub(crate) show_profile_name: bool,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) identities: Vec<IdentityRef>,
}

/// Result of revoking a session family or Personal Access Token (`accountsapi::RevokeResult`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RevokeResult {
    pub(crate) revoked: bool,
}

/// One live session family of the calling user (`accountsapi::SessionSummary`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct SessionSummary {
    pub(crate) id: String,
    pub(crate) client_id: String,
    pub(crate) client_name: String,
    pub(crate) grant_kind: String,
    pub(crate) user_agent: Option<String>,
    pub(crate) ip: Option<String>,
    pub(crate) created_at: String,
    pub(crate) last_used_at: String,
    #[allow(dead_code)]
    pub(crate) access_expires_at: String,
}

/// Metadata of one Personal Access Token owned by the calling user (`accountsapi::PatSummary`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct PatSummary {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) prefix: String,
    pub(crate) access: String,
    pub(crate) resource: Option<String>,
    /// The token may report build statuses; false from a gateway without checks.
    #[serde(default)]
    pub(crate) report: bool,
    #[allow(dead_code)]
    pub(crate) created_at: String,
    pub(crate) expires_at: String,
    pub(crate) last_used_at: Option<String>,
}

/// A newly created Personal Access Token with its plaintext secret shown once (`accountsapi::CreatedPat`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct CreatedPat {
    pub(crate) token: String,
    pub(crate) summary: PatSummary,
}

/// The profile, own-session, and PAT ops as the user whose access token is `bearer`.
pub(crate) struct Profile<'a> {
    gateway: &'a Gateway,
    bearer: &'a str,
}

impl Gateway {
    /// The profile, own-session, and PAT ops as the user whose access token is `bearer`.
    pub(crate) fn profile<'a>(&'a self, bearer: &'a str) -> Profile<'a> {
        Profile { gateway: self, bearer }
    }
}

impl Profile<'_> {
    /// The caller's own account view (`accounts.me`).
    pub(crate) async fn me(&self) -> Result<MeView, OpError> {
        let route = route("accounts.me");
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), None)
            .await
    }

    /// Updates the caller's optional `profile_name` and `show_profile_name` preference (`accounts.updateProfile`).
    pub(crate) async fn update_profile(
        &self,
        profile_name: Option<&str>,
        show_profile_name: bool,
    ) -> Result<MeView, OpError> {
        let route = route("accounts.updateProfile");
        let body = serde_json::json!({
            "profile_name": profile_name,
            "show_profile_name": show_profile_name,
        });
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), Some(&body))
            .await
    }

    /// Lists the caller's live session families, newest activity first (`accounts.listSessions`).
    pub(crate) async fn list_sessions(&self) -> Result<Vec<SessionSummary>, OpError> {
        let route = route("accounts.listSessions");
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), None)
            .await
    }

    /// Revokes one of the caller's session families by `family_id` (`accounts.revokeSession`).
    pub(crate) async fn revoke_session(&self, family_id: &str) -> Result<RevokeResult, OpError> {
        let route = route("accounts.revokeSession");
        let body = serde_json::json!({ "family_id": family_id });
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), Some(&body))
            .await
    }

    /// Creates a Personal Access Token for the caller, revealing its secret once (`accounts.createPat`).
    pub(crate) async fn create_pat(
        &self,
        name: &str,
        access: &str,
        resource: Option<&str>,
        expires_in_days: u32,
        report: bool,
    ) -> Result<CreatedPat, OpError> {
        let route = route("accounts.createPat");
        let body = serde_json::json!({
            "name": name,
            "access": access,
            "resource": resource,
            "expires_in_days": expires_in_days,
            "report": report,
        });
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), Some(&body))
            .await
    }

    /// Lists the caller's non-revoked Personal Access Tokens (`accounts.listPats`).
    pub(crate) async fn list_pats(&self) -> Result<Vec<PatSummary>, OpError> {
        let route = route("accounts.listPats");
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), None)
            .await
    }

    /// Revokes one of the caller's Personal Access Tokens by `pat_id` (`accounts.revokePat`).
    pub(crate) async fn revoke_pat(&self, pat_id: &str) -> Result<RevokeResult, OpError> {
        let route = route("accounts.revokePat");
        let body = serde_json::json!({ "pat_id": pat_id });
        self.gateway
            .fetch(route.method, route.relative(), Some(self.bearer), Some(&body))
            .await
    }
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
