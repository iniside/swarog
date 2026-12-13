//! Every op the CLI calls: wire name, HTTP method and gateway path (`{wildcard}` segments are
//! filled from arguments). One `Route { .. }` literal per entry.

use crate::http::Method;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub wire: &'static str,
    pub method: Method,
    pub path: &'static str,
}

pub const ROUTES: &[Route] = &[
    Route { wire: "accounts.createAgent", method: Method::Post, path: "/accounts/agents" },
    Route { wire: "accounts.listAgents", method: Method::Get, path: "/accounts/agents" },
    Route { wire: "accounts.disableAgent", method: Method::Post, path: "/accounts/agents/disable" },
    Route { wire: "accounts.enableAgent", method: Method::Post, path: "/accounts/agents/enable" },
    Route { wire: "accounts.deleteAgent", method: Method::Post, path: "/accounts/agents/delete" },
    Route { wire: "accounts.issueAgentSession", method: Method::Post, path: "/accounts/agents/session" },
    Route { wire: "tracker.list", method: Method::Post, path: "/tracker/projects/list" },
    Route { wire: "tracker.get", method: Method::Post, path: "/tracker/projects/{id}/get" },
    Route { wire: "tracker.setRepository", method: Method::Post, path: "/tracker/projects/{id}/repository" },
    Route { wire: "tracker.ready", method: Method::Post, path: "/tracker/projects/{id}/items/ready" },
    Route { wire: "tracker.claim", method: Method::Post, path: "/tracker/items/{key}/claim" },
    Route { wire: "tracker.renew", method: Method::Post, path: "/tracker/items/{key}/renew" },
    Route { wire: "tracker.unclaim", method: Method::Post, path: "/tracker/items/{key}/unclaim" },
    Route { wire: "tracker.createItem", method: Method::Post, path: "/tracker/projects/{id}/items" },
    Route { wire: "tracker.getItem", method: Method::Post, path: "/tracker/items/{key}/get" },
    Route { wire: "tracker.listItems", method: Method::Post, path: "/tracker/projects/{id}/items/list" },
    Route { wire: "tracker.comment", method: Method::Post, path: "/tracker/items/{key}/comment" },
    Route { wire: "tracker.recordDecision", method: Method::Post, path: "/tracker/items/{key}/decision" },
    Route { wire: "tracker.setState", method: Method::Post, path: "/tracker/items/{key}/state" },
    Route { wire: "tracker.decisions", method: Method::Post, path: "/tracker/projects/{id}/decisions" },
    Route { wire: "tracker.setFields", method: Method::Post, path: "/tracker/items/{key}/fields" },
    Route { wire: "tracker.link", method: Method::Post, path: "/tracker/items/{key}/link" },
    Route { wire: "tracker.unlink", method: Method::Post, path: "/tracker/items/{key}/unlink" },
    Route { wire: "tracker.myClaims", method: Method::Post, path: "/tracker/my-claims" },
];

pub fn route(wire: &str) -> &'static Route {
    ROUTES.iter().find(|route| route.wire == wire).unwrap_or_else(|| panic!("tracker-cli: no route for {wire}"))
}
