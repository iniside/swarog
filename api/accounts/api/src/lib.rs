//! `accountsapi` — the accounts module's PURE, transport-free capability contract
//! (port of Go's `api/accounts/accountsapi`). It declares the capabilities accounts
//! exposes and applies `#[rpc(prefix = "accounts")]` to each wire capability so
//! the transport-FREE surface (per-method wire envelopes, `METHOD_*` consts, and —
//! for `#[http]` methods — `operations()`/`route_bindings()`) is GENERATED into
//! child `*_rpc` modules. The edge-dependent glue (`Client`, `register_server`,
//! `provide_remote`) lives in the sibling `accountsrpc` crate, which expands this
//! crate's metadata-callback macros (`accounts_token_state_meta!` /
//! `accounts_auth_meta!` / `accounts_directory_meta!`) — so THIS crate never depends
//! on `edge`.
//!
//! The gateway's verifier imports this crate ONLY to name `dyn TokenState` for
//! `registry::require` (rule 4); it never imports the `accounts` impl crate.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

mod actor_labels;
mod customer;
pub use actor_labels::{actor_labels, handle_ids, user_actors, ActorKind, ActorLabel, CLIENT_ACTOR_PREFIX};
pub use customer::{
    CustomerDetails, CustomerProfileView, UserContact, CUSTOMER_LANGUAGES, MAX_PERSON_NAME_BYTES, MAX_PHONE_BYTES,
};

/// Maximum accepted opaque token size in bytes: the refresh token [`Auth::refresh`] rotates
/// and the hosted pages' browser cookie (43-byte base64url). The wider cap leaves format
/// headroom while bounding lookup work from attacker-controlled input.
pub const MAX_OPAQUE_TOKEN_BYTES: usize = 128;

/// Maximum accepted email size in bytes, of a password identity and of a contact email alike.
pub const MAX_EMAIL_BYTES: usize = 320;

/// Maximum accepted `display_name` size in bytes — the cap accounts' registration
/// guard enforces, published here so a consumer sizing a handle input cannot drift
/// from what the register/link handlers actually accept.
pub const MAX_DISPLAY_NAME_BYTES: usize = 128;

/// Maximum accepted handle size in bytes: a display name, `'#'`, and the four-digit
/// discriminator.
pub const MAX_HANDLE_BYTES: usize = MAX_DISPLAY_NAME_BYTES + 5;

/// The most agent accounts one user may own.
pub const MAX_AGENTS_PER_PARENT: usize = 32;

/// Maximum accepted `profile_name` size in bytes.
pub const MAX_PROFILE_NAME_BYTES: usize = 128;

/// Maximum accepted Personal Access Token name size in bytes.
pub const MAX_PAT_NAME_BYTES: usize = 80;

/// Maximum accepted Personal Access Token `resource` scope size in bytes.
pub const MAX_PAT_RESOURCE_BYTES: usize = 128;

/// Maximum active (non-revoked, non-expired) Personal Access Tokens one user may hold.
pub const MAX_PATS_PER_USER: usize = 50;

/// Minimum Personal Access Token lifetime in days.
pub const MIN_PAT_TTL_DAYS: u32 = 1;

/// Maximum Personal Access Token lifetime in days.
pub const MAX_PAT_TTL_DAYS: u32 = 365;

/// Prefix of every Personal Access Token secret.
pub const PAT_PREFIX: &str = "lore_pat_";

/// The message of the one refusal [`ReportTokens::check_report_token`] answers, whatever the reason.
pub const REPORT_TOKEN_REFUSED: &str = "report token refused";

/// Personal Access Token access level permitting read and presign operations.
pub const PAT_ACCESS_READ: &str = "read";

/// Personal Access Token access level permitting read, presign, and write operations.
pub const PAT_ACCESS_WRITE: &str = "write";

/// The `Unauthorized` message of a mint refused because the account or its parent is
/// suspended.
pub const ACCOUNT_SUSPENDED: &str = "accounts: account suspended";

/// Maximum number of ids one [`Directory::users_by_id`] call may carry — the bound
/// on the work a single batched lookup can ask of the store.
pub const MAX_LOOKUP_IDS: usize = 256;

/// The per-client-IP sign-in admission rate, in tokens a second: ONE bucket per client
/// IP, shared by the hosted sign-in form and `POST /accounts/epic/start`. Accounts builds
/// its limiter from this and [`LOGIN_LIMIT_BURST`]; a harness timing that bucket reads
/// the same values instead of restating them.
pub const LOGIN_LIMIT_PER_SEC: f64 = 5.0;

/// The burst of the per-client-IP sign-in bucket [`LOGIN_LIMIT_PER_SEC`] refills: the
/// sign-in attempts (hosted form and Epic start together) one client IP may make back
/// to back before accounts refuses it.
pub const LOGIN_LIMIT_BURST: u32 = 20;

/// The monolith's own front door, the origin of accounts' default OIDC issuer and of every
/// provider's default redirect URI.
#[macro_export]
macro_rules! default_front_origin {
    () => {
        "http://localhost:8080"
    };
}

/// The OIDC issuer accounts publishes when `ACCOUNTS_OIDC_ISSUER` is unset: the monolith's
/// own front door. A launcher whose accounts sits behind another port sets the variable.
pub const DEFAULT_OIDC_ISSUER: &str = concat!(crate::default_front_origin!(), "/accounts/oidc");

/// The audience of a token issued for the Swarog game API: the audience of the dev client
/// and of every client the admin portal creates.
pub const SWAROG_AUDIENCE: &str = "swarog";

/// The client the explicit-only `ACCOUNTS_DEV_SEED` inserts when absent on a dev or proof
/// boot, listing the password, guest and refresh-token grants and the [`SWAROG_AUDIENCE`].
pub const DEV_GAME_CLIENT_ID: &str = "dev-game";

/// Maximum accepted OIDC client id size in bytes, checked before any lookup. A generated id
/// is `c_` and 22 base64url characters.
pub const MAX_CLIENT_ID_BYTES: usize = 64;

/// Maximum accepted access token (JWT) size in bytes. accounts fails to boot when a token
/// with its configured issuer and the longest claims would be larger, and the portal refuses
/// a client whose longest token would be.
pub const MAX_ACCESS_TOKEN_BYTES: usize = 4096;

/// Most audiences one [`TokenVerifier::verify_access_token`] call may accept, checked before
/// any key or store read.
pub const MAX_VERIFY_AUDIENCES: usize = 8;

/// Most bytes of a client secret [`ServiceTokens::mint_service_token`] compares; a generated
/// secret is 46.
pub const MAX_CLIENT_SECRET_BYTES: usize = 256;

/// The JOSE `typ` of an access token (RFC 9068): the accounts verifier and the gateway's
/// both refuse a token whose header says anything else, so another JWT signed by the same
/// key is never taken for an access token.
pub const ACCESS_TOKEN_TYP: &str = "at+jwt";

/// The token type URN (RFC 8693) of an access token, as a token exchange's subject and issued
/// token.
pub const TOKEN_TYPE_ACCESS: &str = "urn:ietf:params:oauth:token-type:access_token";

/// An access token's lifetime: `exp - iat`.
pub const ACCESS_TTL_MINUTES: u64 = 15;

/// How long past `exp` a verifier still accepts an access token, for clock skew between
/// accounts and the verifying process.
pub const ACCESS_EXP_LEEWAY: std::time::Duration = std::time::Duration::from_secs(30);

/// How long a revocation outlives the last token it can refuse: it expires
/// [`ACCESS_TTL_MINUTES`] + [`ACCESS_EXP_LEEWAY`] + this after it was written.
pub const REVOCATION_SKEW_MARGIN: std::time::Duration = std::time::Duration::from_secs(60);

/// How often the gateway's verifier pulls `token_state` for a fresh snapshot, so a revocation
/// committed at accounts refuses its tokens at the gateway from the first pull that starts after
/// the commit.
pub const TOKEN_STATE_PULL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// The oldest `token_state` snapshot a verifier still verifies with, measured from the instant
/// its pull started; past it every bearer is unavailable. accounts publishes a new signing key
/// this long (plus its own JWKS cache) before signing with it.
pub const TOKEN_STATE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(60);

/// The grant types an OIDC client lists: the ways a token may be minted for it.
pub mod grant_types {
    /// Email and password register and login.
    pub const PASSWORD: &str = "password";
    /// Guest creation and a returning guest's login.
    pub const GUEST: &str = "guest";
    /// The OAuth authorization code with PKCE, redeemed at the OIDC token endpoint.
    pub const AUTHORIZATION_CODE: &str = "authorization_code";
    /// Refresh-token rotation.
    pub const REFRESH_TOKEN: &str = "refresh_token";
    /// The OAuth device authorization grant (RFC 8628), for a public client only.
    pub const DEVICE_CODE: &str = "urn:ietf:params:oauth:grant-type:device_code";
    /// The OAuth token exchange (RFC 8693), for a public or a confidential client: its own access
    /// token for a token of one resource of a resource server.
    pub const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
    /// The OAuth client credentials grant (RFC 6749 §4.4), for a confidential client only: a
    /// service token of the client itself for one resource server.
    pub const CLIENT_CREDENTIALS: &str = "client_credentials";
    /// Every grant type, in the order a client stores and the portal offers them.
    pub const ALL: [&str; 7] = [
        PASSWORD,
        GUEST,
        AUTHORIZATION_CODE,
        REFRESH_TOKEN,
        DEVICE_CODE,
        TOKEN_EXCHANGE,
        CLIENT_CREDENTIALS,
    ];
}

/// The OIDC scopes a client may list and an authorization request may ask for.
pub mod scopes {
    /// The OpenID Connect scope.
    pub const OPENID: &str = "openid";
    /// Accepted; changes nothing a client is issued.
    pub const PROFILE: &str = "profile";
    /// Accepted; changes nothing a client is issued.
    pub const OFFLINE_ACCESS: &str = "offline_access";
    /// Every scope, in the order a client stores and the portal offers them.
    pub const ALL: [&str; 3] = [OPENID, PROFILE, OFFLINE_ACCESS];
}

/// Epic's whole environment surface: every variable accounts' provider parse reads for
/// epic. Presence of ANY of these means the operator is configuring epic, including the
/// browser-flow keys, so accounts rejects a malformed browser-flow endpoint even when
/// nothing else about epic is set. A harness that forwards provider configuration keeps
/// its own copy of these keys and pins that copy to this list in a test.
pub const EPIC_ENV_KEYS: &[&str] = &[
    "EPIC_CLIENT_ID",
    "EPIC_JWKS_URL",
    "EPIC_ISSUER_PREFIX",
    "EPIC_CLIENT_SECRET",
    "EPIC_REDIRECT_URI",
    "EPIC_AUTHORIZE_URL",
    "EPIC_TOKEN_URL",
];

/// Google's whole environment surface, read the way [`EPIC_ENV_KEYS`] is: presence of
/// ANY of these means the operator is configuring google, including the browser-flow keys.
pub const GOOGLE_ENV_KEYS: &[&str] = &[
    "GOOGLE_CLIENT_IDS",
    "GOOGLE_JWKS_URL",
    "GOOGLE_CLIENT_SECRET",
    "GOOGLE_OAUTH_CLIENT_ID",
    "GOOGLE_REDIRECT_URI",
    "GOOGLE_AUTHORIZE_URL",
    "GOOGLE_TOKEN_URL",
];

/// The result of a successful register/login/refresh: the caller's product-scoped
/// `user_id`, the short-lived opaque bearer token minted for it, and the refresh
/// token that renews it. The serde field names are the public HTTP response shape
/// (`{user_id, token, refresh_token, access_expires_in_secs}`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub user_id: String,
    pub token: String,
    /// The single-use refresh token: presenting it to [`Auth::refresh`] consumes it
    /// and yields its successor. It outlives `token` and belongs to a family whose
    /// expiry a rotation never extends. Empty when the client the login named does not
    /// hold the `refresh_token` grant ([`grant_types::REFRESH_TOKEN`]): that login is
    /// over once `token` expires.
    pub refresh_token: String,
    /// The lifetime of `token` — far shorter than the refresh token's, which is the
    /// point of the split.
    pub access_expires_in_secs: i64,
}

/// What [`Auth::create_guest`] returns: a provisioned user, its session, and the
/// device ticket — the ONLY time the guest secret is ever readable. Nothing can
/// re-derive it afterwards: only its digest is stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestSession {
    pub user_id: String,
    pub token: String,
    /// The device's refresh token, rotated through [`Auth::refresh`] exactly like a
    /// [`Session`]'s, and empty under the same rule: when the client does not hold the
    /// `refresh_token` grant. It matters most here: a guest is the longest-lived client
    /// class and the only one that cannot re-authenticate from an external identity
    /// provider; without it the device logs back in with `device_secret`.
    pub refresh_token: String,
    /// The lifetime of `token`, not of the refresh family behind it.
    pub access_expires_in_secs: i64,
    /// The `"<subject>.<secret>"` ticket the device stores and replays through
    /// `login_federated("guest", …)`. Revealed exactly once, here.
    pub device_secret: String,
}

/// The confirmation ticket [`Auth::begin_delete`] mints and [`Auth::delete_account`]
/// consumes. `expires_at` is RFC3339 (`"2026-01-02T15:04:05Z"`), so a client can show
/// the user how long the confirmation stays valid.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteTicket {
    pub ticket: String,
    pub expires_at: String,
}

/// The record of a completed deletion: the user that no longer exists, the handle now
/// permanently reserved against it, and when it happened (RFC3339). It outlives the
/// user row — it is what an internal-edge replay is answered from, and what an
/// operator reads afterwards.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteReceipt {
    pub user_id: String,
    pub handle: String,
    pub deleted_at: String,
}

/// One credential mapping `(provider, subject) → user`. Go named this `Identity`;
/// renamed here so it can never be confused with the macro's leading
/// `opsapi::Identity` caller-identity convention. Serde field names are Go's JSON
/// tags, unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRef {
    pub provider: String,
    pub subject: String,
}

/// The single return of [`Auth::me`]: the caller's own user plus the identities
/// list. `handle` is the ONLY front-door read of the caller's own `"Name#1234"` —
/// [`Directory`] is wire-only, so without this field a user could be resolved by a
/// handle it had no way to learn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeView {
    pub user_id: String,
    pub display_name: String,
    pub handle: String,
    #[serde(default)]
    pub profile_name: Option<String>,
    #[serde(default)]
    pub show_profile_name: bool,
    pub identities: Vec<IdentityRef>,
}

/// One user as the rest of the backend sees it: the product-scoped `user_id`, the
/// chosen `display_name`, the globally unique `handle` (`"Name#1234"` — a display name
/// alone is NOT unique) and, as an RFC3339 instant, when the user's longest-lived
/// live session expires. `online_until` is EMPTY when no session is live; it is a
/// session fact, not socket presence — nothing here observes a connected client.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSummary {
    pub user_id: String,
    pub display_name: String,
    pub handle: String,
    #[serde(default)]
    pub profile_name: Option<String>,
    #[serde(default)]
    pub show_profile_name: bool,
    pub online_until: String,
}

/// Resolves users for a consumer that holds ids or a handle — the capability a
/// social feature renders its lists and validates an invite target through. WIRE-ONLY
/// on purpose: no `#[http]` on either method, so a user can never walk the directory
/// through the front door; a consuming module decides what its own caller may ask for.
/// Both methods are pure reads, hence `#[retry_safe]`.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait Directory: Send + Sync {
    /// The summaries for `ids`, in ONE batched lookup. An id that names no user —
    /// including one that is not a canonical uuid — is OMITTED from the result: the
    /// answer is a short vector, never an error, so a caller holding a stale id still
    /// renders the rest of its list. Order does not follow `ids`. More than
    /// [`MAX_LOOKUP_IDS`] ids is `Invalid` (400).
    #[retry_safe]
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error>;

    /// The user whose `"Name#1234"` handle matches, case-insensitively on the name
    /// half. `Ok(None)` is a genuine miss — an unknown handle and a malformed one are
    /// the same answer, so the method is not a grammar oracle. Over
    /// [`MAX_HANDLE_BYTES`] is `Invalid` (400).
    #[retry_safe]
    async fn find_by_handle(&self, handle: String) -> Result<Option<UserSummary>, Error>;
}

/// One OIDC client as the rest of the backend sees it: its store-assigned `client_id`, the
/// `display_name` the portal shows and whether it is `confidential` (holds a secret).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientSummary {
    pub client_id: String,
    pub display_name: String,
    pub confidential: bool,
}

/// Resolves an OIDC client by id — the capability authz checks a client principal through
/// before it writes a grant for it. WIRE-ONLY, like [`Directory`]: no `#[http]`, so no
/// caller can walk the clients through the front door. A pure read, hence `#[retry_safe]`.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait ClientDirectory: Send + Sync {
    /// The client `client_id` names. `Ok(None)` is a genuine miss: an unknown id and a
    /// deleted client's id are the same answer. Over [`MAX_CLIENT_ID_BYTES`] is `Invalid`
    /// (400).
    #[retry_safe]
    async fn find_client(&self, client_id: String) -> Result<Option<ClientSummary>, Error>;
}

/// One agent and the parent that owns it, as [`Agents::parents_of`] answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentParent {
    pub agent_id: String,
    pub parent_id: String,
}

/// The server-known agent-to-parent relation, for a module that must treat an agent as its parent's
/// (the tracker's ownership checks). WIRE-ONLY, like [`Directory`]: no `#[http]`, so no caller
/// can walk the relation through the front door. A pure read, hence `#[retry_safe]`.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait Agents: Send + Sync {
    /// The parent of each agent among `user_ids`. An id that names no user, a user that is not an
    /// agent, or a non-canonical uuid is OMITTED: the answer is a short vector, never an error.
    /// Order does not follow `user_ids`. More than [`MAX_LOOKUP_IDS`] ids is `Invalid` (400).
    #[retry_safe]
    async fn parents_of(&self, user_ids: Vec<String>) -> Result<Vec<AgentParent>, Error>;
}

/// The public half of an ES256 signing key as a JWK (RFC 7517); it has no member a private
/// key could fill.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicJwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
    pub kid: String,
    #[serde(rename = "use")]
    pub use_: String,
    pub alg: String,
}

/// A user or client cut-off: it refuses that subject's access tokens whose `iat` is at
/// or before `revoked_at_unix`, the revocation time in Unix seconds rounded up.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revoked {
    pub id: String,
    pub revoked_at_unix: i64,
}

/// What a verifier needs to check a user access token without calling accounts per
/// request. Every list holds only revocations that can still refuse an unexpired token.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenStateSnapshot {
    /// The `iss` of every access token.
    pub issuer: String,
    /// The signing keys a token's `kid` may name.
    pub keys: Vec<PublicJwk>,
    /// Token families (`sid`) whose every token is refused.
    pub revoked_families: Vec<String>,
    /// Cut-offs by user (`sub`).
    pub revoked_users: Vec<Revoked>,
    /// Cut-offs by client (`client_id`).
    pub revoked_clients: Vec<Revoked>,
}

/// Who an access token speaks for: a user, or a confidential client holding a service token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubjectKind {
    User,
    Client,
}

/// The subject of an access token [`TokenVerifier`] accepted: `id` is the user's id for
/// [`SubjectKind::User`] and the client's id for [`SubjectKind::Client`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedSubject {
    pub kind: SubjectKind,
    pub id: String,
}

/// Verifies an access token for a resource server other than the Swarog game API, whose
/// tokens carry the server's own audience, so the gateway's verifier never takes them.
/// WIRE-ONLY, like [`Directory`]: no `#[http]`. A pure read, hence `#[retry_safe]`.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait TokenVerifier: Send + Sync {
    /// The subject of `token` when it is an ES256 `at+jwt` of this issuer, signed by a live
    /// key, for one of `audiences`, not expired and not revoked, and its user or client
    /// still exists. A token with `is_service_account` set is a [`SubjectKind::Client`]
    /// token, refused by its client's cut-off; any other is a [`SubjectKind::User`] token,
    /// refused by its family's, user's or client's. Every failed check is `Ok(None)`;
    /// `audiences` empty, over [`MAX_VERIFY_AUDIENCES`] or holding [`SWAROG_AUDIENCE`] is
    /// `Invalid`; keys, revocations or rows that cannot be read are `Unavailable`.
    #[retry_safe]
    async fn verify_access_token(
        &self,
        token: String,
        audiences: Vec<String>,
    ) -> Result<Option<VerifiedSubject>, Error>;
}

/// A service token [`ServiceTokens`] minted and how many seconds it lives from the mint.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceToken {
    pub token: String,
    pub expires_in_secs: i64,
}

impl std::fmt::Debug for ServiceToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceToken")
            .field("token", &"<redacted>")
            .field("expires_in_secs", &self.expires_in_secs)
            .finish()
    }
}

/// Mints a confidential client's own service token for a process that calls a resource server
/// as that client. WIRE-ONLY, like [`Directory`]: no `#[http]`, so the gateway never takes a
/// client secret on it.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait ServiceTokens: Send + Sync {
    /// The token `POST /token` with `grant_type=client_credentials` mints for `client_id`
    /// authenticated by `client_secret` and the resource server of `audience`: its `resources`
    /// are what authz answers the client principal for that audience. An `audience` over
    /// authz's `MAX_RESOURCE_AUDIENCE_BYTES`, padded or holding a control character, or no
    /// resource server's, is `Invalid`. An unknown, deleted or public client, a wrong secret, an
    /// id over [`MAX_CLIENT_ID_BYTES`], a secret over [`MAX_CLIENT_SECRET_BYTES`] and a client not
    /// listing `client_credentials` are all the one `Unauthorized`; a client holding no access to
    /// the audience is `Forbidden`; an unreadable store or authz is `Unavailable`.
    async fn mint_service_token(
        &self,
        client_id: String,
        client_secret: String,
        audience: String,
    ) -> Result<ServiceToken, Error>;
}

/// Checks a Personal Access Token that reports build statuses, for a module whose caller sends one in
/// the request instead of signing in. WIRE-ONLY, like [`Directory`]: no `#[http]`.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait ReportTokens: Send + Sync {
    /// The user id of the owner of `token`, when it is a live Personal Access Token with the report
    /// right, limited to exactly `resource_id`, and its owner is not suspended; the token's
    /// `last_used_at` is then now. Every other token is the one `Unauthorized`
    /// [`REPORT_TOKEN_REFUSED`]; a store that cannot be read is `Unavailable`. What the owner may do
    /// on the resource now is the caller's to ask authz. A replay only stamps the use again, hence
    /// `#[retry_safe]`.
    #[retry_safe]
    async fn check_report_token(&self, token: String, resource_id: String) -> Result<String, Error>;
}

/// The verification state of user access tokens, which a verifier pulls and refreshes.
/// WIRE-ONLY: no leading `Identity` and no `#[http]`; it rides the internal mTLS edge.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait TokenState: Send + Sync {
    #[retry_safe]
    async fn token_state(&self) -> Result<TokenStateSnapshot, Error>;
}

/// The accounts module's client-facing capability: the operations that establish or
/// read a user identity. `register`/`login`/`login_federated`/`create_guest`/`refresh`
/// are `auth = "none"` (they CREATE or RENEW the session, so they take no caller
/// identity — `refresh` authenticates by the refresh token in its body); `me` and
/// `link` are
/// `auth = "user"` — they take their caller identity as the leading `Identity` param
/// (injected by the gateway after bearer verification), NEVER a body field. The
/// `body_names` remap keeps Go's public body key `displayName` byte-identical.
///
/// Every op that mints a session carries the `clientId` of the program the tokens are
/// for. An id longer than [`MAX_CLIENT_ID_BYTES`], an unknown client, or a client that
/// does not list the op's grant ([`grant_types`]) is one `Unauthorized` (401): register
/// and login need `password`, `create_guest` and a `"guest"` federated login need
/// `guest`, `refresh` needs the family's client to list `refresh_token`, and any other
/// federated provider needs only an existing client.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait Auth: Send + Sync {
    /// Password self-registration: creates a user + `password` identity, emits
    /// `user.registered` (durably, inside the store tx), mints a session. `NotFound`
    /// (404) unless the deployment opened registration; missing email/password →
    /// `Invalid` (400); an email already registered, compared trimmed and
    /// ASCII-case-insensitively → `Conflict` (409). 201.
    #[http(
        verb = "POST",
        path = "/accounts/register",
        auth = "none",
        success = 201,
        body_names(display_name = "displayName", client_id = "clientId")
    )]
    async fn register(
        &self,
        email: String,
        password: String,
        display_name: String,
        client_id: String,
    ) -> Result<Session, Error>;

    /// Password login; the email is compared trimmed and ASCII-case-insensitively. Bad
    /// credentials — an unknown email or a wrong password, deliberately
    /// indistinguishable so the endpoint does not leak which emails exist — are
    /// `Unauthorized` (401). 200.
    #[http(
        verb = "POST",
        path = "/accounts/login",
        auth = "none",
        success = 200,
        body_names(client_id = "clientId")
    )]
    async fn login(&self, email: String, password: String, client_id: String) -> Result<Session, Error>;

    /// Federated (external identity provider) login: verifies `credential` with the
    /// named `provider` and logs the user in, provisioning on first sight (implicit
    /// registration, emitting `user.registered` then), but never for `guest`: a guest who
    /// registered holds no device secret any more and is `Unauthorized`. An over-long provider name
    /// (checked first, before the name is ever used as a lookup key), a provider name
    /// this build cannot verify, an empty or over-long credential → `Invalid` (400); a
    /// provider this build can verify but this deployment did not configure, or an
    /// identity-provider outage → `Unavailable` (503); a rejected credential →
    /// `Unauthorized` (401). 200.
    #[http(
        verb = "POST",
        path = "/accounts/login/federated",
        auth = "none",
        success = 200,
        body_names(client_id = "clientId")
    )]
    async fn login_federated(&self, provider: String, credential: String, client_id: String) -> Result<Session, Error>;

    /// Mints a brand-new guest user: provisions the user + its `guest` identity,
    /// emits `user.registered` durably in the same transaction, mints a session and
    /// reveals the device ticket EXACTLY ONCE (only its SHA-256 digest is stored, so
    /// no later read can return it). Takes only the client — a guest has nothing to
    /// present yet; the returning device replays the ticket through
    /// [`Auth::login_federated`] under the `"guest"` provider. 201.
    #[http(
        verb = "POST",
        path = "/accounts/guest",
        auth = "none",
        success = 201,
        body_names(client_id = "clientId")
    )]
    async fn create_guest(&self, client_id: String) -> Result<GuestSession, Error>;

    /// Rotates a refresh token: consumes the presented one and answers with its
    /// successor plus a freshly minted access token. Unknown, expired, and replayed
    /// tokens are one indistinguishable `Unauthorized` (401) — a replay outside the
    /// grace window ALSO revokes the whole token family (every access session and
    /// refresh token descended from that login), since a consumed token presented
    /// late is a stolen credential. 200.
    #[http(verb = "POST", path = "/accounts/refresh", auth = "none", success = 200)]
    async fn refresh(&self, refresh_token: String) -> Result<Session, Error>;

    /// The caller's own user + identities (identity injected by the gateway after
    /// bearer verification — the AuthUser trust boundary). 200.
    #[http(verb = "GET", path = "/accounts/me", auth = "user", success = 200)]
    #[retry_safe]
    async fn me(&self, identity: Identity) -> Result<MeView, Error>;

    /// Attaches a second credential to the CALLING user (identity injected by the
    /// gateway after bearer verification): the credential is verified through the same
    /// provider registry, guard order and per-provider byte caps as
    /// [`Auth::login_federated`], so the same 400/401/503 answers apply. Re-linking an
    /// identity the caller already owns is an idempotent success; an identity owned by
    /// ANOTHER user is `Conflict` (409) — accounts are never merged. A guest user
    /// gaining its first non-guest identity emits `user.promoted` durably, in the
    /// transaction that writes the identity. An agent caller is `Forbidden` (403): an agent
    /// holds no login. For [`TOKEN_STATE_MAX_AGE`] after every session of the caller ended (a
    /// password change, a reset, a guest's registration) it is `Unavailable` (503), to a new
    /// session too. Answers with the caller's refreshed view. 200.
    #[http(verb = "POST", path = "/accounts/link", auth = "user", success = 200)]
    async fn link(&self, identity: Identity, provider: String, credential: String) -> Result<MeView, Error>;

    /// Mints the confirmation ticket [`Auth::delete_account`] requires — the second
    /// step that keeps a single stray POST from erasing a user. The ticket is
    /// server-minted, short-lived, and UPSERTED: a user that already holds a live
    /// ticket gets that SAME ticket back instead of a second one, so a client repeating
    /// this call can never invalidate the ticket it already showed its user. Not
    /// `#[retry_safe]` — minting is a mutation; the upsert is what makes a repeat safe. An
    /// agent caller is `Forbidden` (403): only its parent deletes it. 200.
    #[http(verb = "POST", path = "/accounts/delete/begin", auth = "user", success = 200)]
    async fn begin_delete(&self, identity: Identity) -> Result<DeleteTicket, Error>;

    /// Erases the CALLING user: the ticket is consumed, its handle is reserved
    /// permanently (it can never be minted again), a receipt is written, a user revocation
    /// is written and its token families deleted, the user row is deleted — cascading its
    /// identities — and `user.deleted` is appended, ALL in one transaction. An unknown
    /// ticket, an expired one, and one belonging to another user are the same `NotFound` (404),
    /// never `Forbidden` — a 403 would confirm the ticket exists. The caller's agents are
    /// deleted first in the same transaction, each with its own receipt, revocation and
    /// `user.deleted`; an agent caller is `Forbidden` (403).
    ///
    /// `#[retry_safe]` covers exactly one replay: the gateway→accounts **internal-edge**
    /// replay after a reconnect (`opsapi::RetryMode::OnceAfterReconnect`), which the
    /// receipt answers with the original success instead of re-executing. It does NOT
    /// cover a client re-POST: once the gateway's next `token_state` pull carries the user
    /// revocation, its verifier answers 401 before the request reaches this method. A client
    /// learns the outcome from the first response or not at all. 200.
    #[http(verb = "POST", path = "/accounts/delete", auth = "user", success = 200)]
    #[retry_safe]
    async fn delete_account(&self, identity: Identity, ticket: String) -> Result<DeleteReceipt, Error>;
}

/// One agent account as its parent sees it: the agent's user `id`, its `"Name#1234"`
/// `handle`, its `display_name`, when it was created (RFC3339), whether it is
/// `suspended` (its own suspension or its parent's) and who holds its own suspension
/// (`suspended_by`). An agent held only by its parent's suspension is `suspended` with
/// `suspended_by` [`SuspendedBy::None`]: the parent's account is the one to enable.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSummary {
    pub id: String,
    pub handle: String,
    pub display_name: String,
    pub created_at: String,
    pub suspended: bool,
    pub suspended_by: SuspendedBy,
}

/// Who holds an agent's own suspension, on the wire as `"none"`, `"parent"` or `"operator"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SuspendedBy {
    /// The agent has no suspension of its own.
    #[default]
    None,
    /// Its parent disabled it; [`AgentAccounts::enable_agent`] lifts it.
    Parent,
    /// An operator suspended it; its parent's enable is `Forbidden`.
    Operator,
}

/// The agent accounts a user owns: non-human user accounts (no identity, no
/// `user.registered`) the parent creates, lists, disables, enables, deletes and issues sessions for.
/// Every op is `auth = "user"`; a caller that is itself an agent is `Forbidden` ("an agent
/// cannot own agents"), and an `agent_id` that is not one of the caller's agents is `NotFound`
/// (404), never `Forbidden`.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait AgentAccounts: Send + Sync {
    /// Creates an agent owned by the caller. The display name is required and capped at
    /// [`MAX_DISPLAY_NAME_BYTES`] (`Invalid`, 400); a caller owning
    /// [`MAX_AGENTS_PER_PARENT`] agents is `Conflict` (409), as is a display name with no free
    /// handle left; a suspended caller is `Unauthorized` (401) with [`ACCOUNT_SUSPENDED`]. 201.
    #[http(
        verb = "POST",
        path = "/accounts/agents",
        auth = "user",
        success = 201,
        body_names(display_name = "displayName")
    )]
    async fn create_agent(&self, identity: Identity, display_name: String) -> Result<AgentSummary, Error>;

    /// The caller's agents, ordered by id. 200.
    #[http(verb = "GET", path = "/accounts/agents", auth = "user", success = 200)]
    #[retry_safe]
    async fn list_agents(&self, identity: Identity) -> Result<Vec<AgentSummary>, Error>;

    /// Suspends the caller's agent, cutting its live access tokens; its sessions are kept for
    /// [`AgentAccounts::enable_agent`]. An agent already suspended, by its parent or an
    /// operator, is left as it is. Answers the agent's summary. 200.
    #[http(
        verb = "POST",
        path = "/accounts/agents/disable",
        auth = "user",
        success = 200,
        body_names(agent_id = "agentId")
    )]
    #[retry_safe]
    async fn disable_agent(&self, identity: Identity, agent_id: String) -> Result<AgentSummary, Error>;

    /// Lifts the suspension the caller placed on its agent; an agent not suspended is left as
    /// it is. An operator's suspension of the agent is `Forbidden` (403); a suspended caller is
    /// `Unauthorized` (401) with [`ACCOUNT_SUSPENDED`], and one whose sessions all just ended
    /// `Unavailable` (503) as in [`Auth::link`]. Answers the agent's summary. 200.
    #[http(
        verb = "POST",
        path = "/accounts/agents/enable",
        auth = "user",
        success = 200,
        body_names(agent_id = "agentId")
    )]
    #[retry_safe]
    async fn enable_agent(&self, identity: Identity, agent_id: String) -> Result<AgentSummary, Error>;

    /// Deletes the caller's agent in one transaction, as `Auth::delete_account` deletes a user:
    /// its handle reserved for good, a receipt, a user revocation, its token families and
    /// `user.deleted`. Not `#[retry_safe]`: a repeat finds no agent and is `NotFound`. 204.
    #[http(
        verb = "POST",
        path = "/accounts/agents/delete",
        auth = "user",
        success = 204,
        body_names(agent_id = "agentId")
    )]
    async fn delete_agent(&self, identity: Identity, agent_id: String) -> Result<(), Error>;

    /// Mints a session for the caller's agent under `client_id`, a public client listing
    /// `refresh_token`; any other client is `Invalid` (400). Each call is a new token family,
    /// independent of the agent's other sessions. A suspended agent or caller is
    /// `Unauthorized` (401) with [`ACCOUNT_SUSPENDED`], and a caller whose sessions all just
    /// ended `Unavailable` (503) as in [`Auth::link`]. 201.
    #[http(
        verb = "POST",
        path = "/accounts/agents/session",
        auth = "user",
        success = 201,
        body_names(agent_id = "agentId", client_id = "clientId")
    )]
    async fn issue_agent_session(
        &self,
        identity: Identity,
        agent_id: String,
        client_id: String,
    ) -> Result<Session, Error>;
}

/// Result of a session or Personal Access Token revocation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeResult {
    pub revoked: bool,
}

/// One live session family of the calling user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub client_id: String,
    pub client_name: String,
    pub grant_kind: String,
    pub user_agent: Option<String>,
    pub ip: Option<String>,
    pub created_at: String,
    pub last_used_at: String,
    pub access_expires_at: String,
}

/// Metadata of one Personal Access Token owned by the calling user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatSummary {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub access: String,
    pub resource: Option<String>,
    /// Whether the token may report build statuses on `resource`.
    pub report: bool,
    pub created_at: String,
    pub expires_at: String,
    pub last_used_at: Option<String>,
}

/// A newly created Personal Access Token with its plaintext secret shown once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedPat {
    pub token: String,
    pub summary: PatSummary,
}

/// Own-profile display settings, active login sessions, and Personal Access Tokens.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait Profile: Send + Sync {
    /// Updates the calling user's optional `profile_name` and `show_profile_name` preference. 200.
    #[http(verb = "POST", path = "/accounts/profile", auth = "user", success = 200)]
    async fn update_profile(
        &self,
        identity: Identity,
        profile_name: Option<String>,
        show_profile_name: bool,
    ) -> Result<MeView, Error>;

    /// Lists the calling user's live session families, newest activity first. 200.
    #[http(verb = "GET", path = "/accounts/sessions", auth = "user", success = 200)]
    #[retry_safe]
    async fn list_sessions(&self, identity: Identity) -> Result<Vec<SessionSummary>, Error>;

    /// Revokes one of the calling user's session families by `family_id`. 200.
    #[http(verb = "POST", path = "/accounts/sessions/revoke", auth = "user", success = 200)]
    #[retry_safe]
    async fn revoke_session(&self, identity: Identity, family_id: String) -> Result<RevokeResult, Error>;

    /// Creates a Personal Access Token for the calling user, revealing its secret once. 201.
    /// `report` lets it report build statuses ([`ReportTokens`]); it needs a `resource` naming one
    /// Lore repository, else `Invalid`, and a body without it creates a token without the right.
    /// `Unavailable` (503) right after every session of the caller ended, as in [`Auth::link`].
    #[http(verb = "POST", path = "/accounts/pats", auth = "user", success = 201)]
    async fn create_pat(
        &self,
        identity: Identity,
        name: String,
        access: String,
        resource: Option<String>,
        expires_in_days: u32,
        report: bool,
    ) -> Result<CreatedPat, Error>;

    /// Lists the calling user's non-revoked Personal Access Tokens. 200.
    #[http(verb = "GET", path = "/accounts/pats", auth = "user", success = 200)]
    #[retry_safe]
    async fn list_pats(&self, identity: Identity) -> Result<Vec<PatSummary>, Error>;

    /// Revokes one of the calling user's Personal Access Tokens by `pat_id`. 200.
    #[http(verb = "POST", path = "/accounts/pats/revoke", auth = "user", success = 200)]
    #[retry_safe]
    async fn revoke_pat(&self, identity: Identity, pat_id: String) -> Result<RevokeResult, Error>;
}

/// The calling user's own customer profile: contact details, never another user's. The caller is the
/// bearer's user; an agent has none (`Forbidden`).
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait CustomerProfile: Send + Sync {
    /// Reads the profile; one that was never saved reads as empty. 200.
    #[http(verb = "GET", path = "/accounts/customer-profile", auth = "user", success = 200)]
    #[retry_safe]
    async fn customer_profile(&self, identity: Identity) -> Result<CustomerProfileView, Error>;

    /// Replaces the whole profile with `details`, answering it as saved. A body without `details`, a
    /// malformed field and a `contact_email` that is not the read-only one are `Invalid`. A new contact email is not
    /// verified. 200.
    #[http(verb = "POST", path = "/accounts/customer-profile", auth = "user", success = 200)]
    async fn update_customer_profile(
        &self,
        identity: Identity,
        details: Option<CustomerDetails>,
    ) -> Result<CustomerProfileView, Error>;
}

/// Where a mail to another user may go, for a module that is about to send one. WIRE-ONLY, like
/// [`Directory`]: no `#[http]`, so no caller reads another user's address through the front door.
#[rpc(prefix = "accounts")]
#[async_trait]
pub trait Contacts: Send + Sync {
    /// The contact email of `user_id` as it is now. A user with nowhere to mail to, one that does not
    /// exist included, is the answer [`UserContact::NoAddress`]. Every error says nothing about the user
    /// and means ask again later, `NotFound` too: that is a process that does not know the call yet.
    #[retry_safe]
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error>;
}
