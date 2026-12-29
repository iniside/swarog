use std::collections::{BTreeMap, BTreeSet};
#[cfg(windows)]
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use thiserror::Error;

use crate::fleet_env::{
    ACCOUNTS_OVERRIDEABLE_ENV, BUILD_ENV_ALLOWLIST, COMPANIES_APPROVAL_MAILS_PER_HOUR_ENV,
    COMPANIES_INVITATION_MAILS_PER_HOUR_ENV, COMPANIES_SHOP_BASE_URL_ENV, GIFTCARDS_SHOP_BASE_URL_ENV,
    MAIL_OVERRIDEABLE_ENV, MONOLITH_OVERRIDEABLE_ENV, PAYMENTS_SECRETS_KEK_ENV, PROOF_PAYMENTS_SECRETS_KEK,
    SERVICE_ENV_ALLOWLIST, SHIPPING_CARRIER_PROVIDER_ENV, SHIPPING_FAKE_CARRIER_STEP_SECONDS_ENV,
    SHIPPING_RETURN_DAYS_ENV, SHIPPING_SHOP_BASE_URL_ENV, SHIPPING_SHOP_MAILS_PER_HOUR_ENV, STORE_SMALLEST_PAYABLE_ENV,
    SUBSCRIPTIONS_MAILS_PER_HOUR_ENV, SUBSCRIPTIONS_SHOP_BASE_URL_ENV, WISHES_ALERT_DAYS_ENV, WISHES_ALERT_MAILS_ENV,
    WISHES_ALERT_MAILS_PER_HOUR_ENV, WISHES_ALERT_READ_SECONDS_ENV, WISHES_SHOP_BASE_URL_ENV,
};
use crate::fleet_shop::{
    clear_shop_env, DEV_ALERTS_ENV, DEV_CARRIER_ENV, DEV_GIFTCARDS_ENV, DEV_INVITATIONS_ENV, DEV_ORDER_MAIL_ENV,
    DEV_SHOP_SESSION_ENV, DEV_SUBSCRIPTIONS_ENV, POINTS_PROVIDER_ENV, PROOF_ALERTS_ENV, PROOF_CARRIER_ENV,
    PROOF_GIFTCARDS_ENV, PROOF_INVITATIONS_ENV, PROOF_ORDER_MAIL_ENV, PROOF_SHOP_SESSION_ENV, PROOF_SUBSCRIPTIONS_ENV,
};

/// The prefix of every google key accounts reads (`accountsapi::GOOGLE_ENV_KEYS`). Both
/// `Proof` overlays drop every key under it ([`clear_provider_env`]) so no ambient shell
/// value reaches a proof fleet: any one google key present makes accounts parse google as
/// configured. The split overlay then pins google against the loopback OIDC fixture
/// ([`PROOF_GOOGLE_CLIENT_ID`]), which splitproof's `[A6]`/`[P8]` and `[BG*]` checks
/// assert. The monolith overlay pins nothing, so google stays known but unconfigured there:
/// the only way to execute the `KnownButUnconfigured` 503 arm that separates "no such
/// provider" (400) from "not configured here" (503), asserted as `[A6m]`/`[P8m]`. An
/// ambient `GOOGLE_CLIENT_IDS` would otherwise silently delete that assertion rather than
/// fail it.
pub(crate) const GOOGLE_ENV_PREFIX: &str = "GOOGLE_";

/// The prefix of every epic key accounts reads (`accountsapi::EPIC_ENV_KEYS`). Both `Proof`
/// overlays drop every key under it before pinning epic to the OIDC fixture, so an ambient
/// epic key the pins do not overwrite (`EPIC_AUTHORIZE_URL`, and in the monolith the
/// browser-flow keys too) never rides along beside them.
pub(crate) const EPIC_ENV_PREFIX: &str = "EPIC_";

/// Drops every accounts provider key from a `Proof` service env, by prefix rather than by
/// list, so a provider key added to the allowlists is cleared here with no other edit.
fn clear_provider_env(env: &mut BTreeMap<String, String>) {
    env.retain(|key, _| !key.starts_with(GOOGLE_ENV_PREFIX) && !key.starts_with(EPIC_ENV_PREFIX));
}

/// The `MAIL_SMTP_*` group the `Proof` overlay CLEARS from `mail`'s OWN env (never
/// `accounts.env`, which [`clear_provider_env`] clears by prefix). Proof always pins
/// `MAIL_PROVIDER=log` afterward, so this is not about exercising an unconfigured-provider
/// arm: it is about never letting an operator's ambient SMTP credentials (developing
/// against a real relay) survive into the verification fleet — a partial ambient
/// `MAIL_SMTP_*` group would otherwise either dial a live relay under `smtp` or, once
/// re-pinned to `log`, fail startup outright (`mail`'s config refuses any `MAIL_SMTP_*`
/// value set while the provider is not `smtp`).
const PROOF_CLEARED_MAIL_SMTP_ENV: &[&str] = &[
    "MAIL_SMTP_HOST",
    "MAIL_SMTP_PORT",
    "MAIL_SMTP_USERNAME",
    "MAIL_SMTP_PASSWORD",
    "MAIL_SMTP_TLS",
];

/// The loopback OIDC fixture `tools/splitproof` stands up so a FEDERATED credential is
/// mintable without a live identity provider, and the `epic` configuration the `Proof`
/// flavor points at it. Declared here because the fleet env and the harness's signer must
/// agree; the origin is written ONCE and the JWKS url and the bind port are both derived
/// from it, so no edit can point the fleet and the fixture at different places.
macro_rules! proof_oidc_origin {
    () => {
        "http://127.0.0.1:8099"
    };
}

pub const PROOF_OIDC_ISSUER: &str = proof_oidc_origin!();
pub const PROOF_OIDC_JWKS_URL: &str = concat!(proof_oidc_origin!(), "/jwks");
pub const PROOF_OIDC_CLIENT_ID: &str = "splitproof-epic-client";
/// The client id the split `Proof` overlay configures `google` with, as both its token
/// audience (`GOOGLE_CLIENT_IDS`) and its browser-flow client (`GOOGLE_OAUTH_CLIENT_ID`),
/// verified against the same fixture's JWKS. splitproof's `[BG1]` reads it off the
/// authorize URL.
pub const PROOF_GOOGLE_CLIENT_ID: &str = "splitproof-google-client";

/// The issuer the split `Proof` overlay gives accounts-svc: gateway-svc's origin, where
/// clients reach `/accounts/oidc` in the split.
pub const PROOF_ACCOUNTS_ISSUER_SPLIT: &str = concat!(crate::split_gateway_origin!(), "/accounts/oidc");
/// The issuer the monolith `Proof` overlay pins, on the monolith's own port.
pub const PROOF_ACCOUNTS_ISSUER_MONOLITH: &str = "http://127.0.0.1:8080/accounts/oidc";

/// A plain copy of `testdb::DEV_ACCOUNTS_SIGNING_KEK`, which verifyctl's
/// `tests/dev_signing_kek.rs` pins through the fleet builders: depending on testdb would put
/// its sqlx's ring into processctl's normal deps.
pub(crate) const DEV_ACCOUNTS_SIGNING_KEK: &str = "c3dhcm9nLWRldi1hY2NvdW50cy1zaWduaW5nLWtlayE=";

/// The dev `WEBHOOKS_SECRETS_KEK` every launcher that boots webhooks hands it: base64 of the 32 bytes
/// `swarog-dev-webhooks-secrets-kek!`. A fixed dev value only; a real host generates its own.
pub(crate) const DEV_WEBHOOKS_SECRETS_KEK: &str = "c3dhcm9nLWRldi13ZWJob29rcy1zZWNyZXRzLWtlayE=";

/// The issuer the split `Development` fleet gives accounts-svc: gateway-svc's origin, the
/// split's front door. Port 8080 there is characters-svc, so accounts' own default
/// (the monolith's port) would name the wrong process.
pub(crate) const DEV_ACCOUNTS_ISSUER_SPLIT: &str =
    concat!("http://localhost:", crate::split_gateway_port!(), "/accounts/oidc");

/// The google callback the split `Proof` overlay gives accounts-svc, on gateway-svc's origin.
pub(crate) const PROOF_GOOGLE_REDIRECT_URI_SPLIT: &str =
    concat!(crate::split_gateway_origin!(), "/accounts/oidc/google/callback");
/// The epic callback the split `Proof` overlay gives accounts-svc, on gateway-svc's origin.
pub(crate) const PROOF_EPIC_REDIRECT_URI_SPLIT: &str =
    concat!(crate::split_gateway_origin!(), "/accounts/epic/callback");

/// The provider every fleet flavor configures `mail` with, and the value
/// `tools/splitproof` asserts a delivered row was sent BY. The harness reads this
/// const rather than repeating the string, so re-pointing a fleet at another provider
/// cannot leave the proof asserting a value nothing writes. `log` renders the message
/// to the service log and never dials a relay — a verification run must not send real
/// outbound mail.
pub const PROOF_MAIL_PROVIDER: &str = "log";

/// The envelope sender the fleet pins alongside [`PROOF_MAIL_PROVIDER`]. `mail` FAILS
/// STARTUP on a provider without a from-address, so the pair is written together.
pub const PROOF_MAIL_FROM: &str = "dev@localhost";

pub const PROOF_ERP_PROVIDER: &str = "fake";

/// The proof fleet's `WEBHOOKS_OUTBOUND_ALLOWLIST`: `tools/splitproof`'s `[WH*]` receivers listen on
/// loopback, which webhooks' outbound guard refuses unless allowlisted. Proof only: the Development
/// fleet and a real host keep the allowlist empty.
pub const PROOF_WEBHOOKS_OUTBOUND_ALLOWLIST: &str = "127.0.0.1";

/// The split proof fleet's `STORE_SECRETS_KEK`: base64 of the 32 bytes `swarog-proof-store-secrets-kek!!`.
/// store seals the fake provider's webhook secret under it when `tools/splitproof`'s `[SHOP*]` checks
/// post it through store's `set-secret` form; store arms the fake provider only when a KEK is set and a
/// sealed secret is stored. Proof only:
/// the Development fleet keeps the key overrideable and a real host generates its own.
pub const PROOF_STORE_SECRETS_KEK: &str = "c3dhcm9nLXByb29mLXN0b3JlLXNlY3JldHMta2VrISE=";

/// The env variable webhooks reads its extra trusted roots from (`webhooks::OUTBOUND_EXTRA_ROOTS_ENV`,
/// spelled out here because a tool does not depend on a module crate). The proof fleet alone sets it.
const WEBHOOKS_OUTBOUND_EXTRA_ROOTS_ENV: &str = "WEBHOOKS_OUTBOUND_EXTRA_ROOTS";

/// The TLS files of `tools/splitproof`'s HTTPS webhook receivers, in the launcher's run directory
/// beside the edge CA: a CA, and a leaf for `127.0.0.1` it signed with its PKCS#8 key, all PEM.
/// The launcher mints them before boot; the proof fleet hands `ca_cert` to webhooks as its only
/// extra trusted root, in both topologies, and the receivers serve `leaf_cert` and `leaf_key`.
/// The root widens no address a send may dial: that stays [`PROOF_WEBHOOKS_OUTBOUND_ALLOWLIST`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofWebhooksTls {
    pub ca_cert: PathBuf,
    pub leaf_cert: PathBuf,
    pub leaf_key: PathBuf,
}

impl ProofWebhooksTls {
    /// The files in the directory of `edge_ca_cert`, the path a launcher passes as
    /// [`FleetInputs::edge_ca_cert`].
    pub fn beside(edge_ca_cert: &Path) -> ProofWebhooksTls {
        let dir = edge_ca_cert.parent().unwrap_or_else(|| Path::new(""));
        ProofWebhooksTls {
            ca_cert: dir.join("webhooks-receiver-ca.crt"),
            leaf_cert: dir.join("webhooks-receiver.crt"),
            leaf_key: dir.join("webhooks-receiver.key"),
        }
    }
}

/// The storefront origins a `begin_payment` return URL may point at: the fleet's public HTTP
/// port, where the monolith serves the app at `/kovan/`.
pub const PROOF_STORE_RETURN_ORIGINS: &str = "http://127.0.0.1:8080,http://localhost:8080";

/// The Lore resource server every fleet flavor declares, in both topologies: lorehub's
/// `LORE_AUDIENCE` and `LORE_RESOURCE_TEMPLATE`, and the values `tools/splitproof` asserts an
/// exchanged token against. A web audience, which no OIDC client may carry, and a template
/// written as the URL parser writes it, so `authzapi::ResourceServer::validate` accepts the
/// pair and lorehub's `init` boots. Nothing dials this host: it names a Lore server, and accounts
/// only copies it into the token. Neither key is on an overrideable list, so no ambient value
/// reaches a fleet.
pub const PROOF_LORE_AUDIENCE: &str = "http://lore.localhost";
/// The resource template beside [`PROOF_LORE_AUDIENCE`]; `{id}` is the repository id.
pub const PROOF_LORE_RESOURCE_TEMPLATE: &str = "http://lore.localhost/repo/{id}";
/// lorehub's `LORE_ROOT_DOMAINS` beside [`PROOF_LORE_AUDIENCE`], which every token for the resource
/// server carries: `127.0.0.1`, the host `tools/splitproof` dials the front at in both topologies
/// (gateway-svc's origin in the split, [`PROOF_ACCOUNTS_ISSUER_MONOLITH`]'s in the monolith), where
/// a Lore client sends such a token.
pub const PROOF_LORE_ROOT_DOMAINS: &str = "127.0.0.1";
/// lorehub's `LORE_LOGIN_AUDIENCE` in every fleet flavor, in both topologies: the audience of the Lore
/// CLI login client's tokens, which lorehub accepts beside [`PROOF_LORE_AUDIENCE`]. Not a web audience
/// and not `swarog`, so lorehub boots; the portal accepts it as a client's audience.
pub const PROOF_LORE_LOGIN_AUDIENCE: &str = "lore-cli";
/// `LORE_ALLOCATOR` of every process that links Lore's crates: their own allocator keeps several
/// times the memory (`docs/reference/lorehub.md`).
pub const LORE_ALLOCATOR: &str = "system";
/// lorehub's `LORE_GRPC_URL` in the `Proof` flavor, in both topologies: the fake loreserver
/// `tools/splitproof` serves on loopback h2c, so the event bridge runs in the proof fleet. Plain
/// http: the bridge's TLS dial is proven by lorehub's unit tests, not here.
pub const PROOF_LORE_GRPC_URL: &str = "http://127.0.0.1:8102";
/// The confidential client the `Proof` lorehub bridge mints its service token as
/// (`LOREHUB_BRIDGE_CLIENT_ID`). `tools/splitproof` seeds it and its global role on kind `lorehub`
/// by SQL; nothing else creates it, and the `Development` flavor runs no bridge.
pub const PROOF_LOREHUB_BRIDGE_CLIENT_ID: &str = "splitproof-lore-bridge";
/// The secret of [`PROOF_LOREHUB_BRIDGE_CLIENT_ID`] (`LOREHUB_BRIDGE_CLIENT_SECRET`), seeded as its
/// digest. A fixed dev value, like the signing KEK: it guards a client that `tools/splitproof`
/// deletes, with its role, once its proof phase ends; a run that fails while its fleet starts
/// leaves both behind until the next run's seed.
pub const PROOF_LOREHUB_BRIDGE_CLIENT_SECRET: &str = "cs_splitproof-lore-bridge-secret";
/// The `Proof` bridge's sweep period (`LOREHUB_BRIDGE_SWEEP_SECS`), so a new repository and a
/// change the fake makes are reconciled within seconds instead of the 60 s default.
pub const PROOF_LOREHUB_BRIDGE_SWEEP_SECS: &str = "5";
/// lorehub's anonymous client (`LOREHUB_PUBLIC_CLIENT_ID`) in the `Proof` flavor, in both topologies:
/// a repository is public while this client holds `public-viewer` on it. `tools/splitproof`
/// seeds the client row by SQL, since authz checks a client principal against accounts.
pub const PROOF_LOREHUB_PUBLIC_CLIENT_ID: &str = "splitproof-lore-public";

/// The port [`PROOF_LORE_GRPC_URL`] names, for the harness to bind.
pub fn proof_lore_grpc_port() -> u16 {
    PROOF_LORE_GRPC_URL
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .expect("PROOF_LORE_GRPC_URL carries an explicit port")
}

/// The lorehub event bridge's four variables in the `Proof` flavor, the same in both topologies.
fn proof_lore_bridge_env() -> [(&'static str, &'static str); 4] {
    [
        ("LORE_GRPC_URL", PROOF_LORE_GRPC_URL),
        ("LOREHUB_BRIDGE_CLIENT_ID", PROOF_LOREHUB_BRIDGE_CLIENT_ID),
        ("LOREHUB_BRIDGE_CLIENT_SECRET", PROOF_LOREHUB_BRIDGE_CLIENT_SECRET),
        ("LOREHUB_BRIDGE_SWEEP_SECS", PROOF_LOREHUB_BRIDGE_SWEEP_SECS),
    ]
}

/// The party lease the `Proof` flavor pins (the module's floor, `MIN_LEASE_SECS`) so the
/// harness can watch a lease expire inside its budget; Development keeps the module default.
pub const PROOF_PARTY_LEASE_SECS: &str = "10";

/// gateway-svc's front-door HTTP rate (tokens a second per client IP) that the `Proof`
/// flavor pins as `RATE_LIMIT_RPS`, and that `tools/splitproof` reasons about when it
/// waits for that bucket to refill between sign-in bursts; pinned so neither an ambient
/// `RATE_LIMIT_RPS` nor a changed gateway-svc default can move it under the harness.
pub const PROOF_GATEWAY_RATE_LIMIT_RPS: f64 = 20.0;

/// The burst of the front-door bucket [`PROOF_GATEWAY_RATE_LIMIT_RPS`] refills, pinned
/// as `RATE_LIMIT_BURST` on the `Proof` gateway-svc.
pub const PROOF_GATEWAY_RATE_LIMIT_BURST: u32 = 40;

/// The `RATE_LIMIT_RPS` and `RATE_LIMIT_BURST` both fleet flavors pin on the monolith: its
/// per-IP limiter is on by default and the harness drives it from one address.
pub const MONOLITH_HARNESS_RATE_LIMIT: &str = "1000000";

/// The port [`PROOF_OIDC_ISSUER`] names, for the harness to bind.
pub fn proof_oidc_port() -> u16 {
    PROOF_OIDC_ISSUER
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .expect("PROOF_OIDC_ISSUER carries an explicit port")
}

/// Cap on splitproof's own sqlx assertion pool, consumed BY the harness
/// (`tools/splitproof`) so this reserve line is an enforced bound rather than a guess:
/// sqlx's default cap is 10, which would silently outgrow the itemized estimate below.
pub const SPLITPROOF_ASSERTION_POOL_MAX: u32 = 4;

/// Sessions held by splitproof's `[REPLICAS]` phase, which runs a SECOND
/// leaderboard-svc — cloned from the canonical spec, so it reserves exactly what any
/// DB-backed split service does — alongside the whole fleet. It is deliberately not a
/// fleet member (that would trip the fleet-drift preflight), so the budget must charge
/// it here or the real peak is one DB-backed process more than the fleet charges.
pub const SPLITPROOF_REPLICA_SESSIONS: u32 = SPLIT_SERVICE_POOL_MAX + DB_PROCESS_DEDICATED_SESSIONS;

/// Sessions the local Postgres reserves for dev tooling running ALONGSIDE the fleet,
/// carved out of the usable budget before the processes get any. This is a HEURISTIC
/// reserve — an itemized estimate, deliberately not derivation machinery. The named
/// breakdown (add a new always-on consumer by item, never by nudging a bare number):
///
/// | item                                                     | sessions |
/// |----------------------------------------------------------|----------|
/// | splitproof's own sqlx assertion pool                     | 4 (= [`SPLITPROOF_ASSERTION_POOL_MAX`]) |
/// | splitproof's `[REPLICAS]` second leaderboard-svc         | 14 (= [`SPLITPROOF_REPLICA_SESSIONS`]) |
/// | devctl psql seeding / adminctl                           | 1        |
/// | eventctl ad-hoc operator session                         | 1        |
/// | asyncevents poison-recovery burst                        | 2 (= [`AE_TRANSIENT_POISON_SESSIONS`]) |
/// | slack                                                    | 2        |
/// | **total**                                                | **24**   |
///
/// The assertion-pool, replica and poison-burst terms are the consts the real mechanisms
/// are built from, so those lines track behavior; the other items are hand-estimated.
pub const HARNESS_RESERVE: u32 =
    SPLITPROOF_ASSERTION_POOL_MAX + SPLITPROOF_REPLICA_SESSIONS + 1 + 1 + AE_TRANSIENT_POISON_SESSIONS + 2;

/// Sessions a stock cluster withholds from ordinary roles
/// (`superuser_reserved_connections`, verified against the local cluster 2026-07-29).
/// It sizes the RECOMMENDED provisioning below; it is never assumed of a live cluster,
/// which reports its own reserved settings to [`PgSessionCapacity`].
pub(crate) const SUPERUSER_RESERVED_CONNECTIONS: u32 = 3;

/// The `max_connections` this repo asks an operator to provision — enough for
/// [`USABLE_PG_SESSIONS`] beside a stock reservation. Nothing in Postgres enforces
/// it, so [`require_pg_session_floor`] asks the live cluster what it actually offers
/// before a rollout spawns anything.
pub const REQUIRED_MAX_CONNECTIONS: u32 = 512;

/// Postgres sessions the FULL split fleet plus [`HARNESS_RESERVE`] is derived within.
/// A rollout is charged its OWN reservation rather than this number, so a smaller
/// topology runs on a smaller cluster.
pub(crate) const USABLE_PG_SESSIONS: u32 = REQUIRED_MAX_CONNECTIONS - SUPERUSER_RESERVED_CONNECTIONS;

/// Usable Postgres sessions the whole fleet + monolith must fit within.
/// [`HARNESS_RESERVE`] is subtracted so the fleet is charged only its own share.
pub const PG_SESSION_BUDGET: u32 = USABLE_PG_SESSIONS - HARNESS_RESERVE;

// Local `u32` mirrors of the plane/module session constants that own the real
// mechanism. Kept as plain numbers so the RUNTIME fleet build carries no dependency on
// the heavy `asyncevents`/`invalidation`/`scheduler` crates; the
// `pool_budget_dedicated_matches_exported_session_constants` test (dev-deps on those
// crates) fails the build if any mirror drifts from its source of truth.
/// Mirror of `asyncevents::WORKERS` — dedicated delivery backends per DB process.
pub(crate) const AE_WORKERS: u32 = 2;
/// Mirror of `asyncevents::WAKEUP_SESSIONS` — the one NOTIFY wake-up `PgListener`.
pub(crate) const AE_WAKEUP_SESSIONS: u32 = 1;
/// Mirror of `invalidation::LISTEN_SESSIONS` — the one cache-invalidation `PgListener`.
pub(crate) const INVALIDATION_LISTEN_SESSIONS: u32 = 1;
/// Mirror of `scheduler::DEDICATED_FIRE_SESSIONS` — the scheduler's per-fire connections
/// (the tick's and one operator Fire now).
pub(crate) const SCHEDULER_FIRE_SESSIONS: u32 = 2;
/// Mirror of `app::DEFAULT_PIPE_CLIENTS` — the pgpipe shared clients per DB process.
pub(crate) const PIPE_CLIENTS: u32 = 4;
/// Mirror of `app::DEFAULT_PIPE_TX_CONNECTIONS` — the pgpipe transaction pool per DB process.
pub(crate) const PIPE_TX_CONNECTIONS: u32 = 4;
/// Mirror of `asyncevents::TRANSIENT_POISON_SESSIONS` — transient poison-recovery burst
/// headroom. NOT charged per service; it rides inside [`HARNESS_RESERVE`]'s breakdown.
pub(crate) const AE_TRANSIENT_POISON_SESSIONS: u32 = 2;

/// Dedicated sessions EVERY DB-backed process reserves: both planes are constructed in
/// any process with a DB (DB ⇒ plane), so the worst case is the delivery workers + the
/// wake-up listener + the invalidation listener. A process without durable subs or cache
/// registrations holds fewer at runtime; reserving the full set is the safe
/// over-approximation for an exhaustion invariant. The COUNTS are drift-proof via the
/// mirror test; what needs a human re-audit is a plane growing a new session CATEGORY
/// (that is exactly how the transient-poison headroom arose) — a new category means a
/// new exported const, a new mirror, and a new term here or in the reserve.
pub(crate) const PLANE_DEDICATED_SESSIONS: u32 = AE_WORKERS + AE_WAKEUP_SESSIONS + INVALIDATION_LISTEN_SESSIONS;

/// The pgpipe handle `core/app` opens beside the pool in every DB-backed process.
pub(crate) const PIPE_SESSIONS: u32 = PIPE_CLIENTS + PIPE_TX_CONNECTIONS;

/// Sessions every DB-backed process holds outside its `PgPool`: both planes and pgpipe.
pub const DB_PROCESS_DEDICATED_SESSIONS: u32 = PLANE_DEDICATED_SESSIONS + PIPE_SESSIONS;

/// Per-DB-process pooled-connection cap in the SPLIT: every DB-backed process plus
/// splitproof's `[REPLICAS]` extra one share a single local Postgres. It sits exactly AT
/// core/app's migrate floor (`MIN_DB_POOL_MAX = 2`) — the smallest cap the two-phase
/// migrate can run with, which is sufficient because boot is sequential: the two-phase
/// migrate holds the schema-lock connection plus at most ONE module connection, and HTTP
/// serves only after `start`. The pool's concurrent users — the retention GC sweep, the
/// metrics/invalidation poll refreshes, the `/readyz` DB ping, the HTTP/edge handlers —
/// all wait on the pool rather than erroring, so an undersized pool costs acquire-wait
/// LATENCY, never correctness. A module whose `migrate` needed two connections at once
/// would need this raised (and the budget re-derived), not a local workaround.
const SPLIT_SERVICE_POOL_MAX: u32 = 2;

/// Pooled-connection cap for the MONOLITH — one process hosting every module + both
/// planes, so it affords a larger pool than a single split peer.
const MONOLITH_POOL_MAX: u32 = 20;

/// Compile-time proof that the monolith's single-process reservation fits the budget —
/// the monolith is built outside `FleetSpec::new` (it's one `ServiceSpec`, not a fleet),
/// so this const assertion is its dedicated budget check. It can never drift because it
/// is evaluated from the same consts the monolith's `pool_budget` is built from.
const _: () = assert!(
    MONOLITH_POOL_MAX + DB_PROCESS_DEDICATED_SESSIONS + SCHEDULER_FIRE_SESSIONS <= PG_SESSION_BUDGET,
    "monolith Postgres session reservation exceeds PG_SESSION_BUDGET"
);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FleetInputs {
    pub database_url: String,
    pub edge_ca_cert: PathBuf,
    pub edge_ca_key: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FleetFlavor {
    Development,
    Proof,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceSpec {
    pub name: &'static str,
    pub executable_package: &'static str,
    pub http_port: u16,
    pub edge_port: Option<u16>,
    pub client_port: Option<u16>,
    pub dependencies: Vec<&'static str>,
    pub env: BTreeMap<String, String>,
    /// Application settings that may be overridden from the single inherited
    /// environment snapshot. Topology wiring and bind addresses are never listed.
    pub overrideable_env: &'static [&'static str],
    /// This process's Postgres session reservation. `pool_max` is ALSO the value
    /// injected as `DATABASE_POOL_MAX_CONNECTIONS` (one field feeds BOTH the spawned
    /// process's runtime pool AND the fleet-wide exhaustion invariant), so runtime and
    /// invariant can never disagree. A DB-less process (gateway-svc) reserves `0`/`0`
    /// and gets no env injection.
    pub pool_budget: PoolBudget,
}

/// A process's Postgres session reservation, split into the pooled cap and the
/// dedicated sessions it holds OUTSIDE the pool. Their sum is what the fleet-wide
/// [`PG_SESSION_BUDGET`] invariant charges against one local Postgres.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolBudget {
    /// `PgPool` max_connections, injected as `DATABASE_POOL_MAX_CONNECTIONS`. `0` marks
    /// a DB-less process (no pool, env not injected).
    pub pool_max: u32,
    /// Dedicated Postgres sessions held outside the pool (plane delivery workers,
    /// NOTIFY listeners, the pgpipe handle, the scheduler's per-fire connection). Derived from the
    /// exported session constants of the real crates — see the module-level
    /// `AE_*`/`INVALIDATION_*`/`SCHEDULER_*` mirrors and their anti-drift test.
    pub dedicated: u32,
}

impl PoolBudget {
    /// Sessions this process holds against the one local Postgres.
    pub fn sessions(self) -> u32 {
        self.pool_max + self.dedicated
    }
}

#[derive(Clone, Debug)]
pub struct EnvironmentSnapshot {
    inherited: BTreeMap<String, String>,
}

impl EnvironmentSnapshot {
    pub fn capture() -> Self {
        Self {
            inherited: std::env::vars().collect(),
        }
    }

    /// Constructs a deterministic snapshot, primarily for tooling tests.
    pub fn from_values(values: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            inherited: values.into_iter().collect(),
        }
    }

    pub fn value(&self, key: &str) -> Option<&str> {
        self.lookup(key).map(String::as_str)
    }

    pub fn build_environment(&self) -> BTreeMap<String, String> {
        // LIB and INCLUDE are synthesized from the locally discovered toolchain.
        // They are not inherited authorities and therefore are not allowlist entries.
        // Only the Windows arm mutates `env`, so the binding is `mut` only there.
        #[cfg(windows)]
        let mut env = self.filtered(BUILD_ENV_ALLOWLIST);
        #[cfg(not(windows))]
        let env = self.filtered(BUILD_ENV_ALLOWLIST);
        #[cfg(windows)]
        append_msvc_linker_path(&mut env);
        env
    }

    pub fn runtime_environment(&self) -> BTreeMap<String, String> {
        self.filtered(SERVICE_ENV_ALLOWLIST)
    }

    fn filtered(&self, allowlist: &[&str]) -> BTreeMap<String, String> {
        allowlist
            .iter()
            .filter_map(|key| self.lookup(key).cloned().map(|value| ((*key).to_string(), value)))
            .collect()
    }

    fn lookup(&self, key: &str) -> Option<&String> {
        #[cfg(windows)]
        {
            self.inherited
                .iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
                .map(|(_, value)| value)
        }
        #[cfg(not(windows))]
        {
            self.inherited.get(key)
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FleetSpec {
    services: Vec<ServiceSpec>,
}

#[derive(Debug, Error)]
pub enum FleetError {
    #[error("unknown service {0}")]
    UnknownService(String),
    #[error("duplicate service {0}")]
    DuplicateService(String),
    #[error("fleet Postgres session reservation {total} exceeds budget {budget}")]
    PoolBudgetExceeded { total: u32, budget: u32 },
    #[error("service {service} depends on unknown service {dependency}")]
    UnknownDependency { service: String, dependency: String },
    #[error("service {service} dependency {dependency} must appear earlier in startup order")]
    DependencyNotEarlier { service: String, dependency: String },
    #[error("fleet drift: cmd/*-svc on disk {on_disk:?} != canonical fleet {canonical:?}")]
    DiskDrift {
        on_disk: Vec<String>,
        canonical: Vec<String>,
    },
    #[error("read service directory {path}: {source}")]
    ReadDirectory {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("read entry in service directory {path}: {source}")]
    ReadDirectoryEntry {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("read service entry type for {path}: {source}")]
    ReadEntryType {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{}", pg_session_floor_message(*.capacity, *.required))]
    PgSessionFloor { capacity: PgSessionCapacity, required: u32 },
    #[error("read the Postgres session settings from the configured DATABASE_URL: {0}")]
    PgSessionProbe(String),
}

/// What a live cluster actually offers, as the cluster itself reports it — never
/// assumed from [`SUPERUSER_RESERVED_CONNECTIONS`], which an operator is free to raise
/// alongside `max_connections` and thereby hand the fleet fewer sessions than the same
/// `max_connections` implied here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PgSessionCapacity {
    pub max_connections: u32,
    /// `superuser_reserved_connections` plus PostgreSQL 16+'s `reserved_connections`
    /// (the reservation for `pg_use_reserved_connections`), both withheld from the
    /// fleet's ordinary role.
    pub reserved: u32,
}

impl PgSessionCapacity {
    /// Sessions an ordinary role can actually open.
    pub fn usable(self) -> u32 {
        self.max_connections.saturating_sub(self.reserved)
    }
}

/// The DSN every rollout tool falls back to when `DATABASE_URL` is unset — and the one
/// `core/app` itself defaults to, so a fleet spawned without the variable connects HERE.
/// A preflight that skipped the probe on a missing `DATABASE_URL` would be probing the
/// one case where the fleet still opens every session it reserved.
pub const DEFAULT_DATABASE_URL: &str = "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

/// How long the probe waits for the cluster to answer before the rollout is refused.
const PG_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Refuses the rollout unless the cluster at `database_url` offers `required` sessions
/// to ordinary roles. Blocking (it owns a current-thread runtime) because the
/// supervisors that boot a fleet are synchronous; an async caller reads the same three
/// settings itself and applies [`check_pg_session_floor`] to the answer.
///
/// `required` is the CALLER's own reservation — the fleet it is about to spawn, plus
/// [`HARNESS_RESERVE`] where the harness runs alongside it — so a monolith rollout is
/// not refused for a split fleet's needs.
///
/// Call it BEFORE spawning anything: a cluster too small for the rollout fails here,
/// loudly, instead of exhausting connections part-way through a boot.
pub fn require_pg_session_floor(database_url: &str, required: u32) -> Result<(), FleetError> {
    check_pg_session_floor(read_pg_session_capacity(database_url)?, required)
}

/// The verdict over an already-observed capacity, with no I/O of its own, so the
/// blocking and async callers reach one conclusion carrying one remedy.
pub fn check_pg_session_floor(capacity: PgSessionCapacity, required: u32) -> Result<(), FleetError> {
    if capacity.usable() >= required {
        return Ok(());
    }
    Err(FleetError::PgSessionFloor { capacity, required })
}

/// The remedy names the recommended provisioning, or more where the operator's own
/// reservations put [`REQUIRED_MAX_CONNECTIONS`] out of reach of this rollout.
fn pg_session_floor_message(capacity: PgSessionCapacity, required: u32) -> String {
    let suggested = REQUIRED_MAX_CONNECTIONS.max(required + capacity.reserved);
    format!(
        "Postgres offers {usable} sessions to ordinary roles (max_connections {max}, \
         {reserved} reserved), below the {required} this rollout reserves. Raise the \
         cluster:\n    ALTER SYSTEM SET max_connections = {suggested};\nthen RESTART the \
         Postgres server — max_connections is postmaster-context, so pg_reload_conf() does \
         NOT apply it.",
        usable = capacity.usable(),
        max = capacity.max_connections,
        reserved = capacity.reserved,
    )
}

/// Reads `max_connections` and BOTH reservation settings in one round-trip.
/// `reserved_connections` exists only from PostgreSQL 16, so it is read through the
/// missing-ok form and counts as zero on an older cluster.
pub fn read_pg_session_capacity(database_url: &str) -> Result<PgSessionCapacity, FleetError> {
    use sqlx::Connection as _;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|source| FleetError::PgSessionProbe(source.to_string()))?;
    let (max_connections, superuser_reserved, reserved) = runtime.block_on(async {
        tokio::time::timeout(PG_PROBE_TIMEOUT, async {
            let mut connection = sqlx::PgConnection::connect(database_url).await?;
            let row: (i32, i32, i32) = sqlx::query_as(PG_SESSION_CAPACITY_SQL)
                .fetch_one(&mut connection)
                .await?;
            connection.close().await?;
            Ok::<(i32, i32, i32), sqlx::Error>(row)
        })
        .await
        .map_err(|_| FleetError::PgSessionProbe(format!("no answer within {PG_PROBE_TIMEOUT:?}")))?
        .map_err(|source| FleetError::PgSessionProbe(source.to_string()))
    })?;
    Ok(PgSessionCapacity {
        max_connections: max_connections.max(0) as u32,
        reserved: (superuser_reserved.max(0) + reserved.max(0)) as u32,
    })
}

/// Shared with the async twin in `tools/splitproof`, which reads the same three
/// settings over its own connection.
pub const PG_SESSION_CAPACITY_SQL: &str = "SELECT current_setting('max_connections')::int, \
     current_setting('superuser_reserved_connections')::int, \
     coalesce(current_setting('reserved_connections', true)::int, 0)";

impl FleetSpec {
    pub(crate) fn new(services: Vec<ServiceSpec>) -> Result<Self, FleetError> {
        let names: BTreeSet<_> = services.iter().map(|service| service.name).collect();
        if names.len() != services.len() {
            let mut seen = BTreeSet::new();
            let duplicate = services
                .iter()
                .map(|service| service.name)
                .find(|name| !seen.insert(*name))
                .expect("different lengths imply a duplicate");
            return Err(FleetError::DuplicateService(duplicate.to_string()));
        }
        for (index, service) in services.iter().enumerate() {
            for dependency in &service.dependencies {
                if !names.contains(dependency) {
                    return Err(FleetError::UnknownDependency {
                        service: service.name.to_string(),
                        dependency: (*dependency).to_string(),
                    });
                }
                if !services[..index].iter().any(|candidate| candidate.name == *dependency) {
                    return Err(FleetError::DependencyNotEarlier {
                        service: service.name.to_string(),
                        dependency: (*dependency).to_string(),
                    });
                }
            }
        }
        // The whole fleet shares ONE local Postgres. Charge every process's pooled cap
        // PLUS its dedicated sessions against the usable budget so the split can never
        // be provisioned into connection exhaustion. `pool_max` here is the SAME value
        // injected as `DATABASE_POOL_MAX_CONNECTIONS`, so this invariant and the running
        // pool size are one number.
        let total: u32 = services.iter().map(|service| service.pool_budget.sessions()).sum();
        if total > PG_SESSION_BUDGET {
            return Err(FleetError::PoolBudgetExceeded {
                total,
                budget: PG_SESSION_BUDGET,
            });
        }
        Ok(Self { services })
    }

    pub fn services(&self) -> &[ServiceSpec] {
        &self.services
    }

    /// The Postgres sessions this fleet reserves — the same sum [`FleetSpec::new`]
    /// charges against [`PG_SESSION_BUDGET`], so what a caller preflights against a
    /// live cluster and what the budget invariant admits are one number. A caller that
    /// also runs the harness adds [`HARNESS_RESERVE`].
    pub fn pg_session_reservation(&self) -> u32 {
        self.services.iter().map(|service| service.pool_budget.sessions()).sum()
    }

    pub fn service(&self, name: &str) -> Result<&ServiceSpec, FleetError> {
        self.services
            .iter()
            .find(|service| service.name == name)
            .ok_or_else(|| FleetError::UnknownService(name.to_string()))
    }

    pub fn validate_disk(&self, cmd_dir: &Path) -> Result<(), FleetError> {
        let entries = std::fs::read_dir(cmd_dir).map_err(|source| FleetError::ReadDirectory {
            path: cmd_dir.to_path_buf(),
            source,
        })?;
        let mut on_disk = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| FleetError::ReadDirectoryEntry {
                path: cmd_dir.to_path_buf(),
                source,
            })?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|source| FleetError::ReadEntryType {
                path: path.clone(),
                source,
            })?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_dir() && name.ends_with("-svc") {
                on_disk.push(name);
            }
        }
        self.validate_names(on_disk)
    }

    pub fn validate_names(&self, names: impl IntoIterator<Item = String>) -> Result<(), FleetError> {
        let mut on_disk: Vec<_> = names.into_iter().collect();
        on_disk.sort();
        let mut canonical: Vec<_> = self.services.iter().map(|service| service.name.to_string()).collect();
        canonical.sort();
        if on_disk == canonical {
            Ok(())
        } else {
            Err(FleetError::DiskDrift { on_disk, canonical })
        }
    }
}

pub fn build_environment() -> BTreeMap<String, String> {
    EnvironmentSnapshot::capture().build_environment()
}

pub fn runtime_environment() -> BTreeMap<String, String> {
    EnvironmentSnapshot::capture().runtime_environment()
}

#[cfg(windows)]
fn append_msvc_linker_path(env: &mut BTreeMap<String, String>) {
    // Read the filtered map being built, not the process environment: a variable the allowlist
    // drops must break discovery here too, not only under a sanitised parent (verifyctl).
    let program_files_x86 = env.get("ProgramFiles(x86)").map(PathBuf::from);
    // VS 2022+ IDE editions install under ProgramFiles; Build Tools and older releases under (x86).
    let visual_studio_roots = [env.get("ProgramFiles").map(PathBuf::from), program_files_x86.clone()];
    let mut candidates = Vec::new();
    for root in visual_studio_roots.into_iter().flatten() {
        let Ok(releases) = std::fs::read_dir(root.join("Microsoft Visual Studio")) else {
            continue;
        };
        for release in releases.filter_map(Result::ok) {
            let Ok(editions) = std::fs::read_dir(release.path()) else {
                continue;
            };
            for edition in editions.filter_map(Result::ok) {
                let tools = edition.path().join("VC/Tools/MSVC");
                let Ok(versions) = std::fs::read_dir(tools) else {
                    continue;
                };
                for version in versions.filter_map(Result::ok) {
                    let tool_root = version.path();
                    let bin = tool_root.join("bin/Hostx64/x64");
                    if bin.join("link.exe").is_file() {
                        candidates.push((version.file_name(), tool_root, bin));
                    }
                }
            }
        }
    }
    candidates.sort();
    let Some((_, msvc_root, linker_dir)) = candidates.pop() else {
        return;
    };
    let sdk = program_files_x86
        .map(|root| root.join("Windows Kits/10"))
        .and_then(|sdk_root| newest_directory(&sdk_root.join("Lib")).map(|version| (sdk_root, version)));

    let mut paths = vec![linker_dir];
    if let Some((sdk_root, version)) = &sdk {
        let sdk_bin = sdk_root.join("bin").join(version).join("x64");
        if sdk_bin.is_dir() {
            paths.push(sdk_bin);
        }
    }
    if let Some(existing) = env.get("PATH") {
        paths.extend(std::env::split_paths(OsStr::new(existing)));
    }
    if let Ok(path) = std::env::join_paths(paths) {
        env.insert("PATH".into(), path.to_string_lossy().into_owned());
    }

    let mut libraries = vec![msvc_root.join("lib/x64")];
    let mut includes = vec![msvc_root.join("include")];
    if let Some((sdk_root, version)) = sdk {
        libraries.extend(
            ["ucrt/x64", "um/x64"]
                .into_iter()
                .map(|suffix| sdk_root.join("Lib").join(&version).join(suffix)),
        );
        includes.extend(
            ["ucrt", "shared", "um", "winrt", "cppwinrt"]
                .into_iter()
                .map(|suffix| sdk_root.join("Include").join(&version).join(suffix)),
        );
    }
    if let Ok(value) = std::env::join_paths(libraries.into_iter().filter(|path| path.is_dir())) {
        env.insert("LIB".into(), value.to_string_lossy().into_owned());
    }
    if let Ok(value) = std::env::join_paths(includes.into_iter().filter(|path| path.is_dir())) {
        env.insert("INCLUDE".into(), value.to_string_lossy().into_owned());
    }
}

#[cfg(windows)]
fn newest_directory(parent: &Path) -> Option<OsString> {
    let mut directories: Vec<_> = std::fs::read_dir(parent)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name())
        .collect();
    directories.sort();
    directories.pop()
}

/// The front door's internal-edge port. It serves ONE inbound face there — the push
/// backplane's `push.deliver` — so a producer process can reach the WebSocket connections
/// it owns. 9013 continues the split's 9000-block; 9012 is mail-svc's.
const GATEWAY_EDGE_PORT: u16 = 9013;

pub fn game_backend_fleet(inputs: &FleetInputs, flavor: FleetFlavor) -> FleetSpec {
    game_backend_fleet_with_environment(inputs, flavor, &EnvironmentSnapshot::capture())
}

pub fn game_backend_fleet_with_environment(
    inputs: &FleetInputs,
    flavor: FleetFlavor,
    environment: &EnvironmentSnapshot,
) -> FleetSpec {
    let db = inputs.database_url.clone();
    let cert = inputs.edge_ca_cert.display().to_string();
    let key = inputs.edge_ca_key.display().to_string();
    let base = || {
        let mut env = environment.runtime_environment();
        env.insert("DATABASE_URL".into(), db.clone());
        env.insert("EDGE_CA_CERT".into(), cert.clone());
        env.insert("EDGE_CA_KEY".into(), key.clone());
        // One field feeds BOTH runtime and invariant: the same cap the fleet charges
        // against PG_SESSION_BUDGET is what the spawned process opens its pool with.
        // Only DB-backed svcs go through `base()`; gateway-svc builds its env separately
        // and never gets this key.
        env.insert(
            "DATABASE_POOL_MAX_CONNECTIONS".into(),
            SPLIT_SERVICE_POOL_MAX.to_string(),
        );
        env
    };
    let service = |name, http_port, edge_port: Option<u16>, dependencies: Vec<&'static str>| {
        let mut env = base();
        env.insert("PORT".into(), format!("127.0.0.1:{http_port}"));
        if let Some(port) = edge_port {
            env.insert("EDGE_ADDR".into(), format!("127.0.0.1:{port}"));
        }
        ServiceSpec {
            name,
            executable_package: name,
            http_port,
            edge_port,
            client_port: None,
            dependencies,
            env,
            overrideable_env: &[],
            pool_budget: PoolBudget {
                pool_max: SPLIT_SERVICE_POOL_MAX,
                dedicated: DB_PROCESS_DEDICATED_SESSIONS,
            },
        }
    };
    let peer = |env: &mut BTreeMap<String, String>, key: &str, port: u16| {
        env.insert(format!("{key}_EDGE_ADDR"), format!("127.0.0.1:{port}"));
    };

    let mut accounts = service("accounts-svc", 8084, Some(9003), vec![]);
    // accounts-svc asks authz-svc about a token exchange's resource through an optional stub,
    // so it needs the address but no `deps` entry: authz-svc already depends on accounts-svc.
    peer(&mut accounts.env, "AUTHZ", 9018);
    // accounts-svc serves the `Directory` a grant checks its user against.
    let mut authz = service("authz-svc", 8100, Some(9018), vec!["accounts-svc"]);
    peer(&mut authz.env, "ACCOUNTS", 9003);
    // authz-svc holds the catalog the lorehub kind is declared in and the grants on a repository;
    // accounts-svc serves the token verifier and the user directory lorehub resolves at init.
    let mut lore = service("lorehub-svc", 8101, Some(9019), vec!["authz-svc", "accounts-svc"]);
    peer(&mut lore.env, "AUTHZ", 9018);
    peer(&mut lore.env, "ACCOUNTS", 9003);
    lore.env
        .insert("LORE_LOGIN_AUDIENCE".into(), PROOF_LORE_LOGIN_AUDIENCE.into());
    lore.env.insert("LORE_AUDIENCE".into(), PROOF_LORE_AUDIENCE.into());
    lore.env
        .insert("LORE_RESOURCE_TEMPLATE".into(), PROOF_LORE_RESOURCE_TEMPLATE.into());
    lore.env
        .insert("LORE_ROOT_DOMAINS".into(), PROOF_LORE_ROOT_DOMAINS.into());
    lore.env.insert("LORE_ALLOCATOR".into(), LORE_ALLOCATOR.into());
    // review asks authz-svc for its grants, lorehub-svc for revisions and accounts-svc's
    // directory for reviewer handles.
    let mut review = service(
        "review-svc",
        8103,
        Some(9020),
        vec!["authz-svc", "lorehub-svc", "accounts-svc"],
    );
    peer(&mut review.env, "AUTHZ", 9018);
    peer(&mut review.env, "LOREHUB", 9019);
    peer(&mut review.env, "ACCOUNTS", 9003);
    // tracker asks authz-svc for its project grants and accounts-svc's directory for members.
    let mut tracker = service("tracker-svc", 8104, Some(9021), vec!["authz-svc", "accounts-svc"]);
    peer(&mut tracker.env, "AUTHZ", 9018);
    peer(&mut tracker.env, "ACCOUNTS", 9003);
    let mut apikeys = service("apikeys-svc", 8091, Some(9009), vec![]);
    let audit = service("audit-svc", 8086, Some(9004), vec![]);
    let mut scheduler = service("scheduler-svc", 8087, Some(9005), vec![]);
    // Beyond the two planes, the scheduler holds one dedicated per-fire connection.
    scheduler.pool_budget.dedicated += SCHEDULER_FIRE_SESSIONS;
    let rating = service("rating-svc", 8089, Some(9007), vec![]);
    let leaderboard = service("leaderboard-svc", 8090, Some(9008), vec![]);
    let mut matches = service("match-svc", 8088, Some(9006), vec!["rating-svc"]);
    peer(&mut matches.env, "RATING", 9007);
    let config = service("config-svc", 8083, Some(9002), vec![]);
    let mut characters = service("characters-svc", 8080, Some(9000), vec!["config-svc"]);
    peer(&mut characters.env, "CONFIG", 9002);
    let mut inventory = service("inventory-svc", 8081, Some(9001), vec!["characters-svc", "config-svc"]);
    peer(&mut inventory.env, "CHARACTERS", 9000);
    peer(&mut inventory.env, "CONFIG", 9002);
    // The `config-svc` dependency is real, not cosmetic: wallet's starter grant reads its
    // knobs through the injected `dyn Config`, and the split's `CachedConfig` is
    // boot-fill-or-fail-startup — wallet-svc cannot come up before config-svc. accounts-svc
    // serves the `Directory` a portal grant checks its user against.
    let mut wallet = service("wallet-svc", 8092, Some(9010), vec!["config-svc", "accounts-svc"]);
    peer(&mut wallet.env, "CONFIG", 9002);
    peer(&mut wallet.env, "ACCOUNTS", 9003);
    let mut notifications = service("notifications-svc", 8093, Some(9011), vec![]);
    // The push backplane's one address: notifications-svc fans `ctx.push()` out to the
    // front's `push.deliver`. NOT a fleet dependency — gateway-svc already depends on
    // notifications-svc, and push is best-effort, so this process must start and run with
    // no front door present.
    peer(&mut notifications.env, "GATEWAY", GATEWAY_EDGE_PORT);
    let mut mail = service("mail-svc", 8094, Some(9012), vec![]);
    let mut friends = service("friends-svc", 8095, Some(9014), vec!["accounts-svc"]);
    peer(&mut friends.env, "ACCOUNTS", 9003);
    let mut groups = service("groups-svc", 8096, Some(9015), vec!["accounts-svc"]);
    peer(&mut groups.env, "ACCOUNTS", 9003);
    let storage = service("storage-svc", 8097, Some(9016), vec![]);
    let mut party = service("party-svc", 8098, Some(9017), vec!["accounts-svc"]);
    peer(&mut party.env, "ACCOUNTS", 9003);
    // Same push-backplane address and the same no-dependency reasoning as notifications-svc.
    peer(&mut party.env, "GATEWAY", GATEWAY_EDGE_PORT);
    let mut store = service("store-svc", 8105, Some(9022), vec![]);
    // Optional stubs, so no `deps` entry: only a request for a company asks companies-svc, only charging the order of a
    // subscription asks payments-svc, and the store sells without giftcards-svc.
    peer(&mut store.env, "COMPANIES", 9028);
    peer(&mut store.env, "PAYMENTS", 9029);
    peer(&mut store.env, "GIFTCARDS", 9032);
    let mut shipping = service("shipping-svc", 8106, Some(9023), vec!["store-svc"]);
    peer(&mut shipping.env, "STORE", 9022);
    let mut opinions = service("opinions-svc", 8109, Some(9026), vec!["store-svc"]);
    peer(&mut opinions.env, "STORE", 9022);
    let mut wishes = service("wishes-svc", 8110, Some(9027), vec!["store-svc", "accounts-svc"]);
    peer(&mut wishes.env, "STORE", 9022);
    peer(&mut wishes.env, "ACCOUNTS", 9003);
    let mut companies = service("companies-svc", 8111, Some(9028), vec!["accounts-svc"]);
    peer(&mut companies.env, "ACCOUNTS", 9003);
    let mut payments = service("payments-svc", 8112, Some(9029), vec!["accounts-svc"]);
    peer(&mut payments.env, "ACCOUNTS", 9003);
    let mut subscriptions = service(
        "subscriptions-svc",
        8113,
        Some(9030),
        vec!["store-svc", "payments-svc", "shipping-svc", "accounts-svc"],
    );
    peer(&mut subscriptions.env, "STORE", 9022);
    peer(&mut subscriptions.env, "PAYMENTS", 9029);
    peer(&mut subscriptions.env, "SHIPPING", 9023);
    peer(&mut subscriptions.env, "ACCOUNTS", 9003);
    let loyalty = service("loyalty-svc", 8114, Some(9031), vec![]);
    let mut giftcards = service("giftcards-svc", 8115, Some(9032), vec![]);
    // Optional stubs: only adding and buying a card ask accounts-svc, and only buying one payments-svc.
    peer(&mut giftcards.env, "ACCOUNTS", 9003);
    peer(&mut giftcards.env, "PAYMENTS", 9029);
    let mut erp = service("erp-svc", 8108, Some(9025), vec!["store-svc", "shipping-svc"]);
    peer(&mut erp.env, "STORE", 9022);
    peer(&mut erp.env, "SHIPPING", 9023);
    // webhooks asks authz-svc whether a subscription's creator may receive an event type.
    let mut webhooks = service("webhooks-svc", 8107, Some(9024), vec!["authz-svc"]);
    peer(&mut webhooks.env, "AUTHZ", 9018);
    webhooks
        .env
        .insert("WEBHOOKS_SECRETS_KEK".into(), DEV_WEBHOOKS_SECRETS_KEK.into());

    let mut gateway_env = environment.runtime_environment();
    gateway_env.insert("EDGE_CA_CERT".into(), cert.clone());
    gateway_env.insert("EDGE_CA_KEY".into(), key.clone());
    gateway_env.insert(
        "PORT".into(),
        concat!("127.0.0.1:", crate::split_gateway_port!()).into(),
    );
    // Explicit because this spec is built inline and never goes through `service()`, which
    // is where every other svc gets its `EDGE_ADDR`. Without it `app::run` falls back to
    // its `:9000` default — characters-svc's port.
    gateway_env.insert("EDGE_ADDR".into(), format!("127.0.0.1:{GATEWAY_EDGE_PORT}"));
    gateway_env.insert("CLIENT_EDGE_ADDR".into(), "127.0.0.1:9100".into());
    gateway_env.insert("TLS_MODE".into(), "off".into());
    for (name, port) in [
        ("CHARACTERS", 9000),
        ("INVENTORY", 9001),
        ("ACCOUNTS", 9003),
        ("MATCH", 9006),
        ("LEADERBOARD", 9008),
        ("APIKEYS", 9009),
        ("WALLET", 9010),
        ("NOTIFICATIONS", 9011),
        ("FRIENDS", 9014),
        ("GROUPS", 9015),
        ("STORAGE", 9016),
        ("PARTY", 9017),
        ("REVIEW", 9020),
        ("LOREHUB", 9019),
        ("TRACKER", 9021),
        ("STORE", 9022),
        ("SHIPPING", 9023),
        ("OPINIONS", 9026),
        ("WISHES", 9027),
        ("COMPANIES", 9028),
        ("PAYMENTS", 9029),
        ("SUBSCRIPTIONS", 9030),
        ("LOYALTY", 9031),
        ("GIFTCARDS", 9032),
        ("WEBHOOKS", 9024),
    ] {
        peer(&mut gateway_env, name, port);
    }
    gateway_env.insert("ADMIN_HTTP_ADDR".into(), "127.0.0.1:8085".into());
    gateway_env.insert("ACCOUNTS_HTTP_ADDR".into(), "127.0.0.1:8084".into());
    // lorehub-svc's HTTP origin, reached as the gateway's gRPC passthrough for Lore's `user_url`.
    gateway_env.insert("LOREHUB_HTTP_ADDR".into(), "127.0.0.1:8101".into());
    gateway_env.insert("STORE_HTTP_ADDR".into(), "127.0.0.1:8105".into());
    gateway_env.insert("PAYMENTS_HTTP_ADDR".into(), "127.0.0.1:8112".into());
    let mut gateway = ServiceSpec {
        name: "gateway-svc",
        executable_package: "gateway-svc",
        http_port: 8082,
        edge_port: Some(GATEWAY_EDGE_PORT),
        client_port: Some(9100),
        dependencies: vec![
            "characters-svc",
            "inventory-svc",
            "accounts-svc",
            "match-svc",
            "leaderboard-svc",
            "apikeys-svc",
            "wallet-svc",
            "notifications-svc",
            "friends-svc",
            "groups-svc",
            "storage-svc",
            "party-svc",
            "review-svc",
            "lorehub-svc",
            "tracker-svc",
            "store-svc",
            "shipping-svc",
            "opinions-svc",
            "wishes-svc",
            "companies-svc",
            "payments-svc",
            "subscriptions-svc",
            "loyalty-svc",
            "giftcards-svc",
            "webhooks-svc",
        ],
        env: gateway_env,
        overrideable_env: &[],
        // Pure-transport front door: no DB, no pool, no plane — reserves nothing and
        // gets no DATABASE_POOL_MAX_CONNECTIONS (gateway_env never went through base()).
        pool_budget: PoolBudget {
            pool_max: 0,
            dedicated: 0,
        },
    };

    let mut admin = service(
        "admin-svc",
        8085,
        None,
        vec![
            "characters-svc",
            "inventory-svc",
            "config-svc",
            "accounts-svc",
            "audit-svc",
            "scheduler-svc",
            "apikeys-svc",
            "wallet-svc",
            "notifications-svc",
            "mail-svc",
            "friends-svc",
            "groups-svc",
            "storage-svc",
            "authz-svc",
            "lorehub-svc",
            "tracker-svc",
            "store-svc",
            "shipping-svc",
            "erp-svc",
            "opinions-svc",
            "wishes-svc",
            "companies-svc",
            "payments-svc",
            "subscriptions-svc",
            "loyalty-svc",
            "giftcards-svc",
        ],
    );
    for (name, port) in [
        ("CHARACTERS", 9000),
        ("INVENTORY", 9001),
        ("CONFIG", 9002),
        ("ACCOUNTS", 9003),
        ("AUDIT", 9004),
        ("SCHEDULER", 9005),
        ("APIKEYS", 9009),
        ("WALLET", 9010),
        ("NOTIFICATIONS", 9011),
        ("MAIL", 9012),
        ("FRIENDS", 9014),
        ("GROUPS", 9015),
        ("STORAGE", 9016),
        ("AUTHZ", 9018),
        ("LOREHUB", 9019),
        ("TRACKER", 9021),
        ("STORE", 9022),
        ("SHIPPING", 9023),
        ("ERP", 9025),
        ("OPINIONS", 9026),
        ("WISHES", 9027),
        ("COMPANIES", 9028),
        ("PAYMENTS", 9029),
        ("SUBSCRIPTIONS", 9030),
        ("LOYALTY", 9031),
        ("GIFTCARDS", 9032),
    ] {
        peer(&mut admin.env, name, port);
    }
    admin.env.insert("ADMIN_COOKIE_SECURE".into(), "0".into());
    admin.env.insert("TRUSTED_PROXY_CIDRS".into(), "127.0.0.1/32".into());

    accounts.overrideable_env = ACCOUNTS_OVERRIDEABLE_ENV;
    apikeys.overrideable_env = &["APIKEYS_DEV_SEED"];
    scheduler.overrideable_env = &["SCHEDULER_ENABLED"];
    inventory.overrideable_env = &["INVENTORY_DEV_GRANT"];
    admin.overrideable_env = &["ADMIN_COOKIE_SECURE", "TRUSTED_PROXY_CIDRS", "ADMIN_DEPLOYMENT_NAME"];
    wallet.overrideable_env = &["WALLET_DEV_SEED"];
    notifications.overrideable_env = &["NOTIFICATIONS_RETENTION_DAYS"];
    mail.overrideable_env = MAIL_OVERRIDEABLE_ENV;
    store.overrideable_env = &["STORE_SECRETS_KEK", STORE_SMALLEST_PAYABLE_ENV];
    payments.overrideable_env = &[PAYMENTS_SECRETS_KEK_ENV];
    shipping.overrideable_env = &[
        SHIPPING_SHOP_BASE_URL_ENV,
        SHIPPING_SHOP_MAILS_PER_HOUR_ENV,
        SHIPPING_RETURN_DAYS_ENV,
        SHIPPING_CARRIER_PROVIDER_ENV,
        SHIPPING_FAKE_CARRIER_STEP_SECONDS_ENV,
    ];
    wishes.overrideable_env = &[
        WISHES_SHOP_BASE_URL_ENV,
        WISHES_ALERT_READ_SECONDS_ENV,
        WISHES_ALERT_DAYS_ENV,
        WISHES_ALERT_MAILS_ENV,
        WISHES_ALERT_MAILS_PER_HOUR_ENV,
    ];
    companies.overrideable_env = &[
        COMPANIES_SHOP_BASE_URL_ENV,
        COMPANIES_INVITATION_MAILS_PER_HOUR_ENV,
        COMPANIES_APPROVAL_MAILS_PER_HOUR_ENV,
    ];
    subscriptions.overrideable_env = &[SUBSCRIPTIONS_SHOP_BASE_URL_ENV, SUBSCRIPTIONS_MAILS_PER_HOUR_ENV];
    giftcards.overrideable_env = &[GIFTCARDS_SHOP_BASE_URL_ENV];

    accounts.env.insert("ACCOUNTS_OPEN_REGISTRATION".into(), "1".into());
    accounts.env.insert("ACCOUNTS_COOKIE_SECURE".into(), "0".into());
    accounts
        .env
        .insert("ACCOUNTS_SIGNING_KEK".into(), DEV_ACCOUNTS_SIGNING_KEK.into());
    accounts
        .env
        .insert("ACCOUNTS_OIDC_ISSUER".into(), DEV_ACCOUNTS_ISSUER_SPLIT.into());
    accounts.env.insert("TRUSTED_PROXY_CIDRS".into(), "127.0.0.1/32".into());
    accounts.env.insert("ACCOUNTS_DEV_SEED".into(), "1".into());
    apikeys.env.insert("APIKEYS_DEV_SEED".into(), "1".into());
    inventory.env.insert("INVENTORY_DEV_GRANT".into(), "1".into());
    wallet.env.insert("WALLET_DEV_SEED".into(), "1".into());
    // Without these the channel is UNDRAINED (`MailConfig::provider == None`) and
    // `/readyz` is red by design — the no-provider readiness check is permanent.
    mail.env.insert("MAIL_PROVIDER".into(), PROOF_MAIL_PROVIDER.into());
    mail.env.insert("MAIL_FROM".into(), PROOF_MAIL_FROM.into());
    erp.env.insert("ERP_PROVIDER".into(), PROOF_ERP_PROVIDER.into());
    let (key, value) = POINTS_PROVIDER_ENV;
    shipping.env.insert(key.into(), value.into());
    store
        .env
        .insert("STORE_RETURN_ORIGINS".into(), PROOF_STORE_RETURN_ORIGINS.into());

    for service in [
        &mut accounts,
        &mut apikeys,
        &mut scheduler,
        &mut inventory,
        &mut admin,
        &mut wallet,
        &mut notifications,
        &mut mail,
        &mut store,
        &mut shipping,
        &mut wishes,
        &mut companies,
        &mut payments,
        &mut subscriptions,
        &mut giftcards,
    ] {
        for key in service.overrideable_env {
            if let Some(value) = environment.value(key) {
                service.env.insert((*key).to_string(), value.to_string());
            }
        }
    }

    if flavor == FleetFlavor::Proof {
        // `[PH5]` drives the presence transitions, which ship DEFAULT OFF because each
        // one is an O(connections) broadcast the front cannot narrow. The proof profile
        // turns them on for the harness ONLY — never the Development fleet, and never
        // the module's own default: a knob weakened to make a proof pass would be
        // proving a configuration nobody runs. The name's authority is
        // `gateway::PRESENCE`, spelled out here because only the two front composition
        // roots may depend on the `gateway` crate (archcheck's single-front-door rule).
        gateway.env.insert("PUSH_PRESENCE".into(), "1".into());
        store
            .env
            .insert("STORE_SECRETS_KEK".into(), PROOF_STORE_SECRETS_KEK.into());
        payments
            .env
            .insert(PAYMENTS_SECRETS_KEK_ENV.into(), PROOF_PAYMENTS_SECRETS_KEK.into());
        webhooks.env.insert(
            "WEBHOOKS_OUTBOUND_ALLOWLIST".into(),
            PROOF_WEBHOOKS_OUTBOUND_ALLOWLIST.into(),
        );
        webhooks.env.insert(
            WEBHOOKS_OUTBOUND_EXTRA_ROOTS_ENV.into(),
            ProofWebhooksTls::beside(&inputs.edge_ca_cert)
                .ca_cert
                .display()
                .to_string(),
        );
        gateway
            .env
            .insert("RATE_LIMIT_RPS".into(), PROOF_GATEWAY_RATE_LIMIT_RPS.to_string());
        gateway
            .env
            .insert("RATE_LIMIT_BURST".into(), PROOF_GATEWAY_RATE_LIMIT_BURST.to_string());
        clear_provider_env(&mut accounts.env);
        clear_shop_env(&mut accounts.env);
        clear_shop_env(&mut store.env);
        clear_shop_env(&mut shipping.env);
        for (key, value) in [PROOF_ORDER_MAIL_ENV].into_iter().chain(PROOF_CARRIER_ENV) {
            shipping.env.insert(key.into(), value.into());
        }
        clear_shop_env(&mut wishes.env);
        let (key, value) = PROOF_ALERTS_ENV;
        wishes.env.insert(key.into(), value.into());
        clear_shop_env(&mut companies.env);
        let (key, value) = PROOF_INVITATIONS_ENV;
        companies.env.insert(key.into(), value.into());
        clear_shop_env(&mut subscriptions.env);
        let (key, value) = PROOF_SUBSCRIPTIONS_ENV;
        subscriptions.env.insert(key.into(), value.into());
        clear_shop_env(&mut giftcards.env);
        let (key, value) = PROOF_GIFTCARDS_ENV;
        giftcards.env.insert(key.into(), value.into());
        for (key, value) in PROOF_SHOP_SESSION_ENV {
            accounts.env.insert(key.into(), value.into());
        }
        accounts
            .env
            .insert("GOOGLE_CLIENT_IDS".into(), PROOF_GOOGLE_CLIENT_ID.into());
        accounts
            .env
            .insert("GOOGLE_OAUTH_CLIENT_ID".into(), PROOF_GOOGLE_CLIENT_ID.into());
        accounts
            .env
            .insert("GOOGLE_JWKS_URL".into(), PROOF_OIDC_JWKS_URL.into());
        accounts.env.insert("GOOGLE_CLIENT_SECRET".into(), "test".into());
        accounts
            .env
            .insert("GOOGLE_REDIRECT_URI".into(), PROOF_GOOGLE_REDIRECT_URI_SPLIT.into());
        accounts
            .env
            .insert("GOOGLE_TOKEN_URL".into(), "http://127.0.0.1:1/token".into());
        accounts.env.insert("ACCOUNTS_OPEN_REGISTRATION".into(), "1".into());
        accounts
            .env
            .insert("ACCOUNTS_SIGNING_KEK".into(), DEV_ACCOUNTS_SIGNING_KEK.into());
        accounts
            .env
            .insert("ACCOUNTS_OIDC_ISSUER".into(), PROOF_ACCOUNTS_ISSUER_SPLIT.into());
        accounts
            .env
            .insert("EPIC_CLIENT_ID".into(), PROOF_OIDC_CLIENT_ID.into());
        accounts.env.insert("EPIC_JWKS_URL".into(), PROOF_OIDC_JWKS_URL.into());
        accounts
            .env
            .insert("EPIC_ISSUER_PREFIX".into(), PROOF_OIDC_ISSUER.into());
        accounts.env.insert("EPIC_CLIENT_SECRET".into(), "test".into());
        accounts
            .env
            .insert("EPIC_REDIRECT_URI".into(), PROOF_EPIC_REDIRECT_URI_SPLIT.into());
        accounts
            .env
            .insert("EPIC_TOKEN_URL".into(), "http://127.0.0.1:1/token".into());
        accounts.env.insert("ACCOUNTS_DEV_SEED".into(), "1".into());
        apikeys.env.insert("APIKEYS_DEV_SEED".into(), "1".into());
        scheduler.env.insert("SCHEDULER_ENABLED".into(), "1".into());
        inventory.env.insert("INVENTORY_DEV_GRANT".into(), "1".into());
        wallet.env.insert("WALLET_DEV_SEED".into(), "1".into());
        party
            .env
            .insert("PARTY_LEASE_SECS".into(), PROOF_PARTY_LEASE_SECS.into());
        for key in PROOF_CLEARED_MAIL_SMTP_ENV {
            mail.env.remove(*key);
        }
        mail.env.insert("MAIL_PROVIDER".into(), PROOF_MAIL_PROVIDER.into());
        mail.env.insert("MAIL_FROM".into(), PROOF_MAIL_FROM.into());
        for (key, value) in proof_lore_bridge_env() {
            lore.env.insert(key.into(), value.into());
        }
        lore.env
            .insert("LOREHUB_PUBLIC_CLIENT_ID".into(), PROOF_LOREHUB_PUBLIC_CLIENT_ID.into());
    }

    FleetSpec::new(vec![
        accounts,
        authz,
        lore,
        review,
        tracker,
        apikeys,
        audit,
        scheduler,
        rating,
        leaderboard,
        matches,
        config,
        characters,
        inventory,
        wallet,
        notifications,
        mail,
        friends,
        groups,
        storage,
        party,
        store,
        shipping,
        opinions,
        wishes,
        companies,
        payments,
        subscriptions,
        loyalty,
        giftcards,
        erp,
        webhooks,
        gateway,
        admin,
    ])
    .expect("the built-in game backend fleet is internally valid")
}

pub fn game_backend_monolith(
    inputs: &FleetInputs,
    flavor: FleetFlavor,
    environment: &EnvironmentSnapshot,
) -> ServiceSpec {
    let (http_port, client_port) = (8080, 9100);
    let mut env = environment.runtime_environment();
    for (key, value) in [
        ("PORT", format!("127.0.0.1:{http_port}")),
        ("DATABASE_URL", inputs.database_url.clone()),
        // One process, all modules + both planes — a larger pool than a split peer, and
        // the same value the const budget assertion above charges for the monolith.
        ("DATABASE_POOL_MAX_CONNECTIONS", MONOLITH_POOL_MAX.to_string()),
        ("CLIENT_EDGE_ADDR", format!("127.0.0.1:{client_port}")),
        ("EDGE_CA_CERT", inputs.edge_ca_cert.display().to_string()),
        ("EDGE_CA_KEY", inputs.edge_ca_key.display().to_string()),
        ("APIKEYS_DEV_SEED", "1".into()),
        ("ACCOUNTS_DEV_SEED", "1".into()),
        ("ACCOUNTS_OPEN_REGISTRATION", "1".into()),
        ("ACCOUNTS_COOKIE_SECURE", "0".into()),
        ("ACCOUNTS_SIGNING_KEK", DEV_ACCOUNTS_SIGNING_KEK.into()),
        ("WEBHOOKS_SECRETS_KEK", DEV_WEBHOOKS_SECRETS_KEK.into()),
        ("INVENTORY_DEV_GRANT", "1".into()),
        ("WALLET_DEV_SEED", "1".into()),
        ("TLS_MODE", "off".into()),
        ("ADMIN_COOKIE_SECURE", "0".into()),
        ("TRUSTED_PROXY_CIDRS", "127.0.0.1/32".into()),
        // Without these the channel is UNDRAINED (`MailConfig::provider == None`) and
        // `/readyz` is red by design — the no-provider readiness check is permanent.
        ("MAIL_PROVIDER", PROOF_MAIL_PROVIDER.into()),
        ("MAIL_FROM", PROOF_MAIL_FROM.into()),
        ("ERP_PROVIDER", PROOF_ERP_PROVIDER.into()),
        (POINTS_PROVIDER_ENV.0, POINTS_PROVIDER_ENV.1.into()),
        ("STORE_RETURN_ORIGINS", PROOF_STORE_RETURN_ORIGINS.into()),
        ("LORE_AUDIENCE", PROOF_LORE_AUDIENCE.into()),
        ("LORE_RESOURCE_TEMPLATE", PROOF_LORE_RESOURCE_TEMPLATE.into()),
        ("LORE_ROOT_DOMAINS", PROOF_LORE_ROOT_DOMAINS.into()),
        ("LORE_LOGIN_AUDIENCE", PROOF_LORE_LOGIN_AUDIENCE.into()),
        ("LORE_ALLOCATOR", LORE_ALLOCATOR.into()),
        // The monolith rate limits per client IP by default; every harness reaches it from
        // one loopback address, so both flavors pin a bucket no run can drain.
        ("RATE_LIMIT_RPS", MONOLITH_HARNESS_RATE_LIMIT.into()),
        ("RATE_LIMIT_BURST", MONOLITH_HARNESS_RATE_LIMIT.into()),
    ] {
        env.insert(key.into(), value);
    }
    if flavor == FleetFlavor::Development {
        for (key, value) in DEV_SHOP_SESSION_ENV.into_iter().chain([
            DEV_ORDER_MAIL_ENV,
            DEV_ALERTS_ENV,
            DEV_INVITATIONS_ENV,
            DEV_SUBSCRIPTIONS_ENV,
            DEV_GIFTCARDS_ENV,
            DEV_CARRIER_ENV,
        ]) {
            env.insert(key.into(), value.into());
        }
    }
    let overrideable_env = MONOLITH_OVERRIDEABLE_ENV;
    for key in overrideable_env {
        if let Some(value) = environment.value(key) {
            env.insert((*key).to_string(), value.to_string());
        }
    }
    if flavor == FleetFlavor::Proof {
        // Proof-only overlay is intentionally last and cannot be weakened by ambient state.
        // Google is cleared and never pinned here: the monolith is where the known but
        // unconfigured provider's 503 arm is proven. Epic is cleared, then pinned below.
        clear_provider_env(&mut env);
        clear_shop_env(&mut env);
        for key in PROOF_CLEARED_MAIL_SMTP_ENV {
            env.remove(*key);
        }
        env.insert("ACCOUNTS_OPEN_REGISTRATION".into(), "1".into());
        env.insert(PAYMENTS_SECRETS_KEK_ENV.into(), PROOF_PAYMENTS_SECRETS_KEK.into());
        env.insert(
            "WEBHOOKS_OUTBOUND_ALLOWLIST".into(),
            PROOF_WEBHOOKS_OUTBOUND_ALLOWLIST.into(),
        );
        env.insert(
            WEBHOOKS_OUTBOUND_EXTRA_ROOTS_ENV.into(),
            ProofWebhooksTls::beside(&inputs.edge_ca_cert)
                .ca_cert
                .display()
                .to_string(),
        );
        env.insert("ACCOUNTS_SIGNING_KEK".into(), DEV_ACCOUNTS_SIGNING_KEK.into());
        env.insert("ACCOUNTS_OIDC_ISSUER".into(), PROOF_ACCOUNTS_ISSUER_MONOLITH.into());
        env.insert("EPIC_CLIENT_ID".into(), PROOF_OIDC_CLIENT_ID.into());
        env.insert("EPIC_JWKS_URL".into(), PROOF_OIDC_JWKS_URL.into());
        env.insert("EPIC_ISSUER_PREFIX".into(), PROOF_OIDC_ISSUER.into());
        env.insert("APIKEYS_DEV_SEED".into(), "1".into());
        env.insert("ACCOUNTS_DEV_SEED".into(), "1".into());
        env.insert("INVENTORY_DEV_GRANT".into(), "1".into());
        env.insert("WALLET_DEV_SEED".into(), "1".into());
        env.insert("PARTY_LEASE_SECS".into(), PROOF_PARTY_LEASE_SECS.into());
        env.insert("MAIL_PROVIDER".into(), PROOF_MAIL_PROVIDER.into());
        env.insert("MAIL_FROM".into(), PROOF_MAIL_FROM.into());
        for (key, value) in proof_lore_bridge_env() {
            env.insert(key.into(), value.into());
        }
        env.insert("LOREHUB_PUBLIC_CLIENT_ID".into(), PROOF_LOREHUB_PUBLIC_CLIENT_ID.into());
    }
    ServiceSpec {
        name: "monolith",
        executable_package: "server",
        http_port,
        edge_port: None,
        client_port: Some(client_port),
        dependencies: vec![],
        env,
        overrideable_env,
        // One process hosts every module + both planes + pgpipe + the scheduler's fire
        // connection. Fits PG_SESSION_BUDGET by the const assertion in this module.
        pool_budget: PoolBudget {
            pool_max: MONOLITH_POOL_MAX,
            dedicated: DB_PROCESS_DEDICATED_SESSIONS + SCHEDULER_FIRE_SESSIONS,
        },
    }
}
