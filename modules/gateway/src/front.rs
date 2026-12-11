//! The shared two-plane front door: one slot registry, one route table, one admission
//! seam, and the HTTP and client-plane handlers that dispatch through both.

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use axum::extract::{ConnectInfo, Request};
use axum::Extension;
use axum::Router;
use contrib::Slots;
use opsapi::{AuthReq, Identity, Status};
use serde_json::value::RawValue;

use crate::keys::{check_api_key, KeyCheck};
use crate::push_ws::{self, PushHub};
use crate::proxy;
use crate::{
    AdmissionDenial, DEFAULT_ADMISSION_BUDGET, KeyVerifier, PushLimits, RouteTable,
    SessionVerifier, TableCell, front_envelope, handle, verify_bearer,
};

/// The front-door façade both public planes dispatch through. The HTTP fallback
/// ([`FrontDoor::router`]) and the client-plane handler ([`FrontDoor::client_plane_handler`])
/// hold the SAME slot registry, verifier, and once-built route table, so route
/// matching, the auth-once trust boundary, and Local/Remote backend selection are one
/// code path regardless of which transport a request arrived on — a fix on one plane
/// cannot drift from the other.
pub struct FrontDoor {
    slots: Arc<Slots>,
    verifier: Arc<dyn SessionVerifier>,
    /// The API-key policy verifier — consulted post-match, pre-auth on BOTH planes.
    key_verifier: Arc<dyn KeyVerifier>,
    /// The whole-credential-admission deadline both planes wrap [`FrontDoor::admit`] in
    /// (default [`DEFAULT_ADMISSION_BUDGET`], overridden from
    /// `CREDENTIAL_ADMISSION_TIMEOUT_MS` via [`Gateway::with_admission_budget`](crate::Gateway::with_admission_budget)).
    admission_budget: Duration,
    /// The route table, in one of two modes (see [`TableCell`]): built ONCE lazily from the
    /// process slots (monolith/standalone), or an externally-refreshed swappable table
    /// (managed describe gateway, D2).
    pub(crate) table: TableCell,
    /// The `/push` WebSocket connections this process owns, with the bounds they are
    /// admitted under. Always present — the route behaves identically in both
    /// topologies, so nothing here is conditional on how the process was composed.
    push: Arc<PushHub>,
    /// The HTTP reverse-proxy passthrough for non-operation routes (`/admin`,
    /// `/accounts/epic`, `/accounts/oidc`), built from the routes the composition root wired via
    /// [`Gateway::with_passthrough`](crate::Gateway::with_passthrough). Empty when nothing is configured, so an
    /// unmatched route stays a 404 (the prior behaviour).
    pub(crate) proxy: proxy::ProxyTable,
}

impl FrontDoor {
    /// A façade over `slots` (the contribution registry the route table is built
    /// from) fronting auth with `verifier` and the key check with `key_verifier`.
    /// `passthroughs` are the `(prefix, origin)` reverse-proxy routes the composition
    /// root supplied — empty for a process that proxies nothing (every unmatched
    /// route stays a 404).
    pub fn new(
        slots: Arc<Slots>,
        verifier: Arc<dyn SessionVerifier>,
        key_verifier: Arc<dyn KeyVerifier>,
        passthroughs: Vec<(String, String)>,
    ) -> FrontDoor {
        FrontDoor {
            slots,
            verifier,
            key_verifier,
            admission_budget: DEFAULT_ADMISSION_BUDGET,
            push: Arc::new(PushHub::new(PushLimits::default())),
            table: TableCell::Slots(OnceLock::new()),
            proxy: proxy::ProxyTable::from_routes(passthroughs),
        }
    }

    /// Overrides the credential-admission budget (builder-style). Called by
    /// [`Gateway::init`](crate::Module::init) when the composition root parsed
    /// `CREDENTIAL_ADMISSION_TIMEOUT_MS`; the unit tests use it to pin a small budget
    /// for the hung-backend proofs.
    pub fn with_admission_budget(mut self, budget: Duration) -> FrontDoor {
        self.admission_budget = budget;
        self
    }

    /// Adds the gRPC passthrough routes (builder-style). Called by [`Gateway::init`](crate::Module::init)
    /// with the routes wired via [`Gateway::with_grpc_passthrough`](crate::Gateway::with_grpc_passthrough).
    pub fn with_grpc_passthrough(self, routes: Vec<(String, String)>) -> FrontDoor {
        FrontDoor { proxy: self.proxy.with_grpc_routes(routes), ..self }
    }

    /// Overrides the `/push` bounds (builder-style). Called by [`Gateway::init`](crate::Module::init) when the
    /// composition root parsed the `PUSH_*` knobs; the unit tests use it to pin small
    /// caps and deadlines.
    pub fn with_push_limits(mut self, limits: PushLimits) -> FrontDoor {
        self.push = Arc::new(PushHub::new(limits));
        self
    }

    /// This process's push connection registry.
    pub(crate) fn push_hub(&self) -> Arc<PushHub> {
        self.push.clone()
    }

    /// Switches the table to the D2 dynamic mode (builder-style): a swappable
    /// [`TableCell::Dynamic`] the `start`-driven describe refresh rebuilds, seeded with an
    /// EMPTY table so requests before the first fetch are un-routable (404) rather than
    /// reading the (op-less) slots. The lazy-from-slots build is never used in this mode.
    pub(crate) fn into_dynamic_routing(mut self) -> FrontDoor {
        let empty = Arc::new(
            RouteTable::build_from_parts(Vec::new(), Vec::new(), Vec::new(), Vec::new())
                .expect("empty route table cannot collide"),
        );
        self.table = TableCell::Dynamic(RwLock::new(empty));
        self
    }

    /// Swaps in a freshly-built route table (D2 describe refresh). A no-op on a
    /// [`TableCell::Slots`] front door — the monolith/standalone table is immutable once
    /// built, so a stray call cannot corrupt it.
    pub(crate) fn install_table(&self, table: Arc<RouteTable>) {
        if let TableCell::Dynamic(cell) = &self.table {
            *cell.write().unwrap() = table;
        }
    }

    /// The route table, built from the slots on first access. By first-request time
    /// every module's `init` (where `OpSet`s are contributed) has completed AND
    /// [`Gateway::start`](crate::Module::start) has already validated the same slots via [`build_table`],
    /// so the lazy build here cannot surface a NEW collision — hence the `expect`.
    ///
    /// [`build_table`]: FrontDoor::build_table
    pub(crate) fn table(&self) -> Arc<RouteTable> {
        match &self.table {
            // Monolith/standalone: build once from the slots (validated in `Gateway::start`).
            TableCell::Slots(cell) => cell
                .get_or_init(|| {
                    self.build_table()
                        .expect("route table already validated in Gateway::start")
                })
                .clone(),
            // Managed describe gateway: whatever the last successful refresh installed (seeded
            // empty until the first fetch). Never held across an await — cloned out here.
            TableCell::Dynamic(cell) => cell.read().unwrap().clone(),
        }
    }

    /// Gracefully stops the currently-materialized route table's dispatch pools
    /// ([`RouteTable::stop_pools`]). Reads the cell WITHOUT materializing it: a `Slots` front
    /// door that never served a request has no table (and thus no pools), and `stop` must not
    /// build one — `table()`'s lazy build would run a collision `expect` during teardown.
    pub(crate) async fn stop_pools(&self) {
        // The RwLock guard is a temporary of this `let` statement, so it is dropped before
        // the await below (the never-held-across-await rule). Poison-tolerant like the rest
        // of the teardown path: a panic elsewhere must not turn this into a second panic that
        // unwinds `App::stop` and skips every remaining module's teardown.
        let table = match &self.table {
            TableCell::Slots(cell) => cell.get().cloned(),
            TableCell::Dynamic(cell) => {
                Some(cell.read().unwrap_or_else(|e| e.into_inner()).clone())
            }
        };
        if let Some(table) = table {
            table.stop_pools().await;
        }
    }

    /// Builds the route table from the current slots, failing on any collision (see
    /// [`RouteTable::build`]). Shared by the eager startup validation
    /// ([`Gateway::start`](crate::Module::start)) and the lazy first-request path ([`FrontDoor::table`]).
    pub(crate) fn build_table(&self) -> anyhow::Result<Arc<RouteTable>> {
        Ok(Arc::new(RouteTable::build(&self.slots)?))
    }

    /// Builds the axum router carrying ONLY the gateway's fallback. `Router::merge`
    /// (used by `Context::mount`) tolerates exactly one fallback across all merged
    /// routers; the durable-events plane and `app` add plain routes, so this is the
    /// sole fallback.
    pub fn router(self: &Arc<Self>) -> Router {
        let front = self.clone();
        // `Option<Extension<ConnectInfo>>`: the real server wires connection info
        // (`into_make_service_with_connect_info` in `app::run`), so the passthrough can
        // set `X-Forwarded-For`; the unit tests call `oneshot` without it → `None`,
        // and the proxy simply omits the direct-peer hop. Read as the request extension
        // because axum's `ConnectInfo` extractor has no optional form.
        // `/push` is a REAL route, added ahead of the fallback: the fallback only sees
        // otherwise-unmatched requests, and an operation can never claim this path (the
        // route table is matched inside the fallback, below this one).
        let push_front = self.clone();
        Router::new()
            .route(
                "/push",
                axum::routing::get(
                    move |peer: Option<Extension<ConnectInfo<SocketAddr>>>,
                          headers: axum::http::HeaderMap,
                          ws: axum::extract::ws::WebSocketUpgrade| {
                        let front = push_front.clone();
                        let peer = peer.map(|Extension(info)| info);
                        async move { push_ws::upgrade(front, peer, headers, ws).await }
                    },
                ),
            )
            .fallback(
                move |peer: Option<Extension<ConnectInfo<SocketAddr>>>, req: Request| {
                    let front = front.clone();
                    async move { handle(front, peer.map(|Extension(info)| info.0), req).await }
                },
            )
    }

    /// The client-plane dispatch handler, installed on an [`edge::ClientPlaneServer`].
    ///
    /// The PINNED response grammar: every FRONT-originated domain outcome — auth
    /// failures included — returns handler `Ok(bytes)` where `bytes` is the generated
    /// response envelope `{status, err}` (the field is `err`, exactly the `#[rpc]`
    /// macro's shape — see [`front_envelope`]). The transport-level `Err` (which the
    /// client-plane server surfaces as `ok:false`) is reserved for transport faults and is
    /// NEVER used for a domain failure, so a client decodes ONE grammar:
    /// check `ok`, then decode the payload and check `status`.
    pub fn client_plane_handler(self: &Arc<Self>) -> edge::ClientPlaneHandler {
        let front = self.clone();
        Arc::new(move |method, token, api_key, payload| {
            let front = front.clone();
            Box::pin(async move { Ok(front.handle_client_plane(method, token, api_key, payload).await) })
        })
    }

    /// One client-plane call: the same match → auth-once → dispatch the HTTP handler
    /// runs, minus the HTTP body/path translation (the client speaks the wire request
    /// shape directly, so there is no `OpBinding::decode`/`encode` on this path).
    ///
    ///   1. **Well-formedness gate:** the payload must be JSON. Without this gate,
    ///      garbage gets topology-DEPENDENT errors — a Local invoker's parse failure
    ///      answers `Invalid`, but a Remote peer's surfaces as transport
    ///      `Unavailable`: same input, 400 vs 503. Rejecting at the front pins it.
    ///   2. **Match by method** — the allow-list gate: only `#[http]`-bound ops are
    ///      in the table, so a wire-only internal method (e.g. `characters.ownerOf`)
    ///      is NotFound here even though a peer edge would serve it.
    ///   3. **API-key check** — AFTER the method match (an unknown method stays
    ///      NotFound; the key check must not leak which methods exist) and before
    ///      session auth, same order as the HTTP plane: missing → Unauthorized,
    ///      unknown/revoked → Unauthorized, policy miss → Forbidden.
    ///   4. **Auth-once:** `token` is ATTACKER-CONTROLLED input (a claim, not an
    ///      identity — the client envelope carries no identity field by design).
    ///      For an `AuthReq::User` op it is required and verified via the
    ///      [`SessionVerifier`]; only the VERIFIED user_id becomes the `Identity`
    ///      threaded downstream, and nothing downstream re-verifies. `AuthReq::None`
    ///      runs with `Identity::none()`.
    ///   5. **Dispatch** and return the wire response bytes VERBATIM — the domain
    ///      `Status` already rides inside the generated response envelope. A backend
    ///      `Err(opsapi::Error)` is re-serialized as the same `{status, err}` shape.
    pub(crate) async fn handle_client_plane(
        &self,
        method: String,
        token: Option<String>,
        api_key: Option<String>,
        payload: Vec<u8>,
    ) -> Vec<u8> {
        // (1) Well-formedness gate — malformed JSON is Invalid at the front.
        if serde_json::from_slice::<&RawValue>(&payload).is_err() {
            return front_envelope(Status::Invalid, "malformed request payload");
        }

        // One table snapshot for the whole client call (match + dispatch); `table()` returns
        // an owned `Arc`, so no `.clone()` is needed.
        let table = self.table();

        // (2) Method match — miss means not client-reachable (the allow-list gate).
        let Some(route) = table.find_by_method(&method) else {
            return front_envelope(Status::NotFound, "unknown operation");
        };

        // (3)+(4) Credential admission — the api-key check THEN (for a user-auth op)
        // the session verify, the WHOLE thing bounded by the process's admission
        // budget (see [`FrontDoor::admit`]). A hung key/session backend surfaces as the
        // pinned `Unavailable` envelope, never a leaked handler. The denial renders
        // through the SAME `{status, err}` grammar as before — no new status.
        let identity = match self
            .admit(
                api_key.as_deref(),
                token.as_deref(),
                route.op.auth,
                KeyCheck::Policy(&route.op.method),
            )
            .await
        {
            Ok(id) => id,
            Err(denial) => return front_envelope(denial.status(), denial.message()),
        };

        // (5) Dispatch; the wire response IS the client response (envelope included).
        match table.dispatch(&route.op, identity, payload).await {
            Ok(bytes) => bytes,
            Err(e) => front_envelope(e.status, &e.msg),
        }
    }

    /// The ONE credential-admission seam both public planes funnel through: the api-key
    /// policy check THEN — for an `AuthReq::User` op — the session verify, resolved to
    /// the caller [`Identity`] threaded downstream (`Identity::none()` for `AuthReq::None`).
    /// The WHOLE thing is wrapped in a single [`tokio::time::timeout`] on the process's
    /// [`FrontDoor::admission_budget`], because the underlying `edge::Client` bounds only
    /// the DIAL, not the RPC round-trip: without this a hung apikeys/accounts backend
    /// pins the per-key flight lock ([`keys::RealKeyVerifier`](crate::keys::RealKeyVerifier)) and the global lookup
    /// permits forever, shedding 503 for every request behind it.
    ///
    /// A fired timeout is [`AdmissionDenial::Timeout`], which each front renders into the
    /// SAME existing `Unavailable` class it already uses for a verifier outage (503 on
    /// HTTP, the `Unavailable` envelope on the client plane) — zero new status mappings.
    ///
    /// **RAII-safety the timeout relies on:** dropping the timed-out future is safe.
    /// `RealKeyVerifier`'s flight lock is an `Arc<tokio::sync::Mutex<()>>` held via
    /// `lock_owned()` — the drop releases it, and its `Weak` table entry then upgrades to
    /// nothing and is purged, so the NEXT lookup for that key mints a fresh flight; the
    /// TTL cache is written ONLY on a completed `Ok`, never on cancel/`Err`, so a
    /// cancelled admission poisons nothing. A healed backend therefore serves the very
    /// next request for the same key.
    pub(crate) async fn admit(
        &self,
        api_key: Option<&str>,
        bearer: Option<&str>,
        auth: AuthReq,
        key: KeyCheck<'_>,
    ) -> Result<Identity, AdmissionDenial> {
        match tokio::time::timeout(
            self.admission_budget,
            self.admit_inner(api_key, bearer, auth, key),
        )
        .await
        {
            Ok(result) => result,
            // The whole api-key + session admission exceeded the budget — a hung
            // backend. Fail closed into the existing Unavailable class.
            Err(_elapsed) => Err(AdmissionDenial::Timeout),
        }
    }

    /// The unbounded body of [`FrontDoor::admit`] — the key check then the session
    /// verify. Kept separate so the single `timeout` in `admit` covers BOTH awaits as
    /// one deadline (a hung key lookup and a hung session verify are equally bounded).
    async fn admit_inner(
        &self,
        api_key: Option<&str>,
        bearer: Option<&str>,
        auth: AuthReq,
        key: KeyCheck<'_>,
    ) -> Result<Identity, AdmissionDenial> {
        // (a) API-key check — post-match, pre-auth (Decision 5's exact three-way), in the
        // mode the caller's surface can prove: a policy match for an op, presence and
        // validity for a fixed route.
        check_api_key(&*self.key_verifier, api_key, key)
            .await
            .map_err(AdmissionDenial::Key)?;

        // (b) Auth-once: the single trust boundary. For a user-auth op the bearer is
        // required and verified; only the VERIFIED user_id becomes the identity.
        verify_bearer(&*self.verifier, bearer, auth).await
    }

    /// Re-verifies a live push connection's bind-time bearer, bounded by the same
    /// admission budget. The api key is NOT re-checked: it authorizes the client class at
    /// admission, while a revoked SESSION is what must not survive on an open socket.
    ///
    /// The caller decides what each denial means for the connection — in particular
    /// [`AdmissionDenial::SessionUnavailable`]/[`AdmissionDenial::Timeout`] must not end
    /// it, or an accounts blip would disconnect every user at once.
    ///
    /// It applies the budget itself rather than going through [`FrontDoor::admit`]: there
    /// is no key check to share the deadline with, and re-running one would consult the
    /// apikeys store once per tick per connection for a decision that was made at
    /// admission.
    pub(crate) async fn reverify_push(&self, bearer: &str) -> Result<Identity, AdmissionDenial> {
        match tokio::time::timeout(
            self.admission_budget,
            verify_bearer(&*self.verifier, Some(bearer), AuthReq::User),
        )
        .await
        {
            Ok(result) => result,
            Err(_elapsed) => Err(AdmissionDenial::Timeout),
        }
    }
}
