//! The `lore` control-plane provider: the Lore section's Repositories, Locks, Events, Server
//! instance and Billing pages. Tables come from lore's own schema; every write goes to loreserver
//! (the provider writes no lore table) and its result comes back through the event bridge.
//!
//! Loreserver is reached over one lazily built client of the provider's own, on the bridge's
//! token cache: only the token is shared, the bridge's leader runs keep their own client. With
//! `LORE_GRPC_URL` unset there is no bridge and every loreserver-backed call answers Unavailable.
//! The health check goes to `LORE_HTTP_URL`, which needs no bridge.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use controlplane::{
    ContributionDecl, InvokeCall, InvokeOutcome, Layout, Manifest, NavEntry, NavSection, PageDecl, PanelBody,
    PanelQuery, Point, Primitive, Provider, Role, SearchHit, SearchQuery, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;

use crate::bridge::{Bridge, HealthTarget};
use crate::client::LoreClient;

const MODULE: &str = "lore";

/// The sidebar section the pages sit in, between Players and Economy as the mockup orders it.
pub(crate) const SECTION: &str = "lore";
const SECTION_ORDER: i32 = 20;

pub(crate) const REPOS: &str = "repos";
pub(crate) const LOCKS: &str = "locks";
pub(crate) const EVENTS: &str = "events";
pub(crate) const SERVER: &str = "server";
pub(crate) const BILLING: &str = "billing";

/// Each page as `(id, nav label, icon, nav order, title, subtitle, contribution)`, in nav order.
pub(crate) const PAGES: [(&str, &str, &str, i32, &str, &str, &str); 5] = [
    (REPOS, "Repositories", "repo", 10, "Repositories", "The repositories loreserver registered.", "repos.list"),
    (LOCKS, "Locks", "lock", 30, "Locks", "File locks held on every repository.", "locks.list"),
    (SERVER, "Server instance", "server", 40, "Server instance", "The loreserver this module talks to.", "server.status"),
    (EVENTS, "Events", "activity", 50, "Events", "Pushes, branches and locks as the bridge saw them.", "events.timeline"),
    (BILLING, "Billing & usage", "chart", 60, "Billing & usage", "Seats holding Lore access.", "billing.seats"),
];

/// The Unavailable answer of a loreserver-backed call when no bridge is configured.
pub(crate) const NO_LORESERVER: &str = "LORE_GRPC_URL is not set: lore has no loreserver to call";

pub(crate) struct LoreAdmin {
    /// The configured bridge, shared with the leader's session for its config and token cache.
    bridge: Option<Arc<Bridge>>,
    /// Built on the first loreserver-backed call; the channel connects lazily.
    client: OnceLock<LoreClient>,
    /// `LORE_HTTP_URL`, the health check's target; `None` when unset.
    #[expect(dead_code, reason = "no admin page reads it yet; the first reader removes this")]
    health: Option<HealthTarget>,
}

impl LoreAdmin {
    pub(crate) fn new(bridge: Option<Arc<Bridge>>, health: Option<HealthTarget>) -> LoreAdmin {
        LoreAdmin { bridge, client: OnceLock::new(), health }
    }

    /// The provider's loreserver client, built once over the bridge's token cache.
    fn lore(&self) -> Result<&LoreClient, Error> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let bridge = self.bridge.as_ref().ok_or_else(|| Error::unavailable(NO_LORESERVER))?;
        let client = LoreClient::new(&bridge.config, bridge.tokens.clone())
            .map_err(|e| Error::unavailable(format!("lore: no loreserver client: {e:#}")))?;
        // A concurrent first call may have set it; either client is equivalent.
        let _ = self.client.set(client);
        Ok(self.client.get().expect("set above"))
    }
}

pub(crate) fn manifest() -> Manifest {
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection { id: SECTION.to_string(), label: "Lore".to_string(), order: SECTION_ORDER }],
        entries: PAGES
            .iter()
            .map(|(id, label, icon, order, _, _, _)| NavEntry {
                section: SECTION.to_string(),
                id: id.to_string(),
                label: label.to_string(),
                icon: icon.to_string(),
                order: *order,
                page: id.to_string(),
                counter: None,
            })
            .collect(),
        pages: PAGES
            .iter()
            .map(|(id, _, _, _, title, subtitle, contribution)| PageDecl {
                id: id.to_string(),
                title: title.to_string(),
                subtitle: subtitle.to_string(),
                head_actions: Vec::new(),
                tiles: Vec::new(),
                layout: Layout::Stack(vec![contribution.to_string()]),
                params: Vec::new(),
            })
            .collect(),
        entity_kinds: Vec::new(),
        contributions: PAGES
            .iter()
            .map(|(id, _, _, _, title, _, contribution)| ContributionDecl {
                id: contribution.to_string(),
                point: Point::Page(id.to_string()),
                order: 10,
                title: title.to_string(),
                icon: String::new(),
                min_role: Role::Viewer,
                cache_ttl_s: None,
                deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
                readonly: None,
            })
            .collect(),
        actions: Vec::new(),
        search: Vec::new(),
        writes: true,
    }
}

#[async_trait]
impl Provider for LoreAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        if !PAGES.iter().any(|(_, _, _, _, _, _, contribution)| *contribution == req.contribution) {
            return Err(Error::not_found(format!("{MODULE} has no contribution {:?}", req.contribution)));
        }
        Ok(PanelBody::new(Primitive::Empty {
            title: "Nothing to show".to_string(),
            detail: "This panel has no data source yet.".to_string(),
        }))
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        Ok(Vec::new())
    }

    /// Every lore write calls loreserver, so a provider with no loreserver answers Unavailable
    /// before it looks at the action.
    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        self.lore()?;
        Err(Error::not_found(format!("{MODULE} has no action {:?}", req.action)))
    }
}
