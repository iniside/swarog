//! The OIDC clients in `accounts.oidc_clients`: the programs tokens are issued to. The admin
//! portal and `accountsctl create-client` create them through [`create`], the portal deletes them;
//! `ACCOUNTS_DEV_SEED` (explicit-only, default OFF) inserts the well-known
//! [`accountsapi::DEV_GAME_CLIENT_ID`] and [`DEV_TRACKER_CLIENT_ID`] on a dev or proof boot.

use std::ffi::OsString;
use std::sync::{Arc, OnceLock};

use accountsapi::grant_types::{
    AUTHORIZATION_CODE, CLIENT_CREDENTIALS, DEVICE_CODE, GUEST, PASSWORD, REFRESH_TOKEN, TOKEN_EXCHANGE,
};
use accountsapi::{grant_types, scopes, DEV_GAME_CLIENT_ID, MAX_ACCESS_TOKEN_BYTES, SWAROG_AUDIENCE};
use authzapi::{is_web_audience, root_domain_refusal, MAX_RESOURCE_AUDIENCE_BYTES};
use base64::Engine as _;
use rand::RngCore as _;
use sqlx::{PgConnection, PgPool};

use crate::jwt::Tokens;
use crate::providers;
use crate::secret;
use crate::signing_keys::{self, ISSUER_ENV};
use crate::store::{Revocation, Store};
use crate::web::token::exact_audience;

pub(crate) const DEV_SEED_ENV: &str = "ACCOUNTS_DEV_SEED";

/// The longest client display name the portal accepts.
pub(crate) const MAX_CLIENT_NAME_BYTES: usize = 128;
/// The portal's caps on a client's audience, root domains and redirect URIs.
pub(crate) const MAX_AUDIENCE_BYTES: usize = 128;
pub(crate) const MAX_ROOT_DOMAINS: usize = 8;
pub(crate) const MAX_REDIRECT_URIS: usize = 10;
pub(crate) const MAX_REDIRECT_URI_BYTES: usize = 512;

/// The grants the dev seed binds and the portal's create form pre-picks.
pub(crate) const DEFAULT_GRANTS: [&str; 3] = [PASSWORD, GUEST, REFRESH_TOKEN];

/// The public client the dev seed inserts for the tracker CLI (`tools/tracker-cli`), whose
/// `tracker profile add` defaults to this id; it logs in by device code and refreshes.
pub(crate) const DEV_TRACKER_CLIENT_ID: &str = "tracker-cli";
/// The grants of [`DEV_TRACKER_CLIENT_ID`], in `grant_types::ALL` order.
pub(crate) const DEV_TRACKER_GRANTS: [&str; 2] = [REFRESH_TOKEN, DEVICE_CODE];

/// The only grants a confidential client may hold.
pub(crate) const CONFIDENTIAL_GRANTS: [&str; 4] =
    [AUTHORIZATION_CODE, REFRESH_TOKEN, TOKEN_EXCHANGE, CLIENT_CREDENTIALS];

/// The bounds of a client's device code lifetime, and the lifetime a client is created with.
pub(crate) const MIN_DEVICE_CODE_TTL_SECS: i32 = 2 * 60;
pub(crate) const MAX_DEVICE_CODE_TTL_SECS: i32 = 30 * 60;
pub(crate) const DEFAULT_DEVICE_CODE_TTL_SECS: i32 = 10 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClientRow {
    pub(crate) client_id: String,
    pub(crate) display_name: String,
    pub(crate) grant_types: Vec<String>,
    pub(crate) audience: String,
    pub(crate) default_audience: Option<String>,
    pub(crate) redirect_uris: Vec<String>,
    pub(crate) root_domains: Vec<String>,
    pub(crate) scopes: Vec<String>,
    /// The client stores a secret digest.
    pub(crate) confidential: bool,
    pub(crate) device_code_ttl_secs: i32,
    pub(crate) created: String,
}

type ClientTuple = (
    String,
    String,
    Vec<String>,
    String,
    Option<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    bool,
    i32,
    String,
);

fn client_row(row: ClientTuple) -> ClientRow {
    let (
        client_id,
        display_name,
        grant_types,
        audience,
        default_audience,
        redirect_uris,
        root_domains,
        scopes,
        confidential,
        device_code_ttl_secs,
        created,
    ) = row;
    ClientRow {
        client_id,
        display_name,
        grant_types,
        audience,
        default_audience,
        redirect_uris,
        root_domains,
        scopes,
        confidential,
        device_code_ttl_secs,
        created,
    }
}

const CLIENT_COLUMNS: &str = "client_id, display_name, grant_types, audience, default_audience, redirect_uris, \
     root_domains, scopes, secret_digest IS NOT NULL, device_code_ttl_secs, \
     to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI')";

/// A client the portal creates; `secret_digest` is `None` for a public client.
pub(crate) struct NewClient<'a> {
    pub(crate) display_name: &'a str,
    pub(crate) grants: &'a [String],
    pub(crate) audience: &'a str,
    pub(crate) default_audience: Option<&'a str>,
    pub(crate) redirect_uris: &'a [String],
    pub(crate) root_domains: &'a [String],
    pub(crate) scopes: &'a [String],
    pub(crate) secret_digest: Option<&'a str>,
    pub(crate) device_code_ttl_secs: i32,
}

/// `true` only for an explicitly truthy value (`1`/`true`/`on`, case-insensitive).
pub(crate) fn dev_seed_from(value: Option<OsString>) -> bool {
    value.as_deref().and_then(|v| v.to_str()).is_some_and(crate::truthy)
}

/// `c_` and 16 random bytes in base64url without padding: 22 characters.
pub(crate) fn new_client_id() -> String {
    let mut b = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut b);
    format!("c_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

/// `grant_types::ALL` filtered to the picked names, so a client's grants are stored in one
/// order whatever order they were picked in.
pub(crate) fn canonical_grants(picked: &[String]) -> Vec<String> {
    canonical(&grant_types::ALL, picked)
}

/// `scopes::ALL` filtered to the picked names, in its order.
pub(crate) fn canonical_scopes(picked: &[String]) -> Vec<String> {
    canonical(&scopes::ALL, picked)
}

fn canonical(all: &[&str], picked: &[String]) -> Vec<String> {
    all.iter()
        .filter(|v| picked.iter().any(|p| p == *v))
        .map(|v| (*v).to_string())
        .collect()
}

/// The non-blank lines of `raw`, trimmed, each kept once in first-seen order.
pub(crate) fn listed_lines(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !out.iter().any(|o| o == line) {
            out.push(line.to_string());
        }
    }
    out
}

/// Why `uri` cannot be a redirect URI: it must be absolute `https`, or `http` on a loopback
/// host, with no fragment and within [`MAX_REDIRECT_URI_BYTES`].
pub(crate) fn redirect_uri_refusal(uri: &str) -> Option<String> {
    if uri.len() > MAX_REDIRECT_URI_BYTES {
        return Some(format!("{uri:?} is over {MAX_REDIRECT_URI_BYTES} bytes"));
    }
    let Ok(parsed) = url::Url::parse(uri) else {
        return Some(format!("{uri:?} is not an absolute URL"));
    };
    if parsed.fragment().is_some() {
        return Some(format!("{uri:?} has a fragment"));
    }
    let loopback = match parsed.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Some(format!("{uri:?} has no host")),
    };
    match parsed.scheme() {
        "https" => None,
        "http" if loopback => None,
        _ => Some(format!("{uri:?} is neither https nor http on a loopback host")),
    }
}

/// [`listed_lines`] over every line of every item.
pub(crate) fn listed_items(items: &[String]) -> Vec<String> {
    listed_lines(&items.join("\n"))
}

/// `secs` as a Duration field value: whole minutes in `m`, else seconds in `s`.
pub(crate) fn lifetime(secs: i32) -> String {
    if secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// Why a device code lifetime is refused: it is outside the bounds.
pub(crate) fn device_code_ttl_bounds() -> String {
    format!(
        "must be from {} to {}",
        lifetime(MIN_DEVICE_CODE_TTL_SECS),
        lifetime(MAX_DEVICE_CODE_TTL_SECS)
    )
}

pub(crate) fn device_code_ttl_within(secs: i32) -> bool {
    (MIN_DEVICE_CODE_TTL_SECS..=MAX_DEVICE_CODE_TTL_SECS).contains(&secs)
}

/// A client an operator asks for, before [`create`] checks it. Each list item may hold several
/// lines; blank lines and repeats are dropped.
pub struct NewClientSpec {
    pub display_name: String,
    /// The client gets a secret.
    pub confidential: bool,
    pub grants: Vec<String>,
    /// Blank is [`SWAROG_AUDIENCE`].
    pub audience: String,
    /// The audience a `client_credentials` request naming no target gets; blank is none.
    pub default_audience: Option<String>,
    pub redirect_uris: Vec<String>,
    pub root_domains: Vec<String>,
    pub scopes: Vec<String>,
    /// `None` is [`DEFAULT_DEVICE_CODE_TTL_SECS`].
    pub device_code_ttl_secs: Option<i32>,
}

/// A stored client. `client_secret` is set for a confidential client only; only its digest is
/// stored, so this is the one time it can be read.
pub struct CreatedClient {
    pub client_id: String,
    pub client_secret: Option<String>,
}

/// The part of a [`NewClientSpec`] a refusal names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientField {
    DisplayName,
    Grants,
    Audience,
    DefaultAudience,
    RedirectUris,
    RootDomains,
    Scopes,
    DeviceCodeTtl,
}

/// Why [`create`] stored no client.
#[derive(Debug)]
pub enum ClientRefusal {
    /// The spec is refused on `field` for `reason`.
    Invalid { field: ClientField, reason: String },
    /// The database or the signer failed.
    Failed(anyhow::Error),
}

impl std::fmt::Display for ClientRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientRefusal::Invalid { field, reason } => write!(f, "{field:?}: {reason}"),
            ClientRefusal::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for ClientRefusal {}

impl From<sqlx::Error> for ClientRefusal {
    fn from(e: sqlx::Error) -> ClientRefusal {
        ClientRefusal::Failed(e.into())
    }
}

fn invalid(field: ClientField, reason: impl Into<String>) -> ClientRefusal {
    ClientRefusal::Invalid {
        field,
        reason: reason.into(),
    }
}

/// Checks `spec` and stores it under a generated id. Grants and scopes are stored in their
/// contract order. A confidential client gets a generated secret, of which only the digest is
/// stored. Refuses a client whose longest token, signed by `tokens`, would be over
/// [`MAX_ACCESS_TOKEN_BYTES`].
pub(crate) async fn create(
    store: &Store,
    tokens: &Tokens,
    spec: &NewClientSpec,
) -> Result<CreatedClient, ClientRefusal> {
    use ClientField::*;
    let display = spec.display_name.trim();
    if display.is_empty() {
        return Err(invalid(DisplayName, "required"));
    }
    if display.len() > MAX_CLIENT_NAME_BYTES {
        return Err(invalid(DisplayName, format!("at most {MAX_CLIENT_NAME_BYTES} bytes")));
    }
    if let Some(unknown) = spec.grants.iter().find(|g| !grant_types::ALL.contains(&g.as_str())) {
        return Err(invalid(Grants, format!("{unknown:?} is not a grant type")));
    }
    let grants = canonical_grants(&spec.grants);
    if grants.is_empty() {
        return Err(invalid(Grants, "pick at least one grant type"));
    }
    let confidential = spec.confidential;
    if confidential && grants.iter().any(|g| !CONFIDENTIAL_GRANTS.contains(&g.as_str())) {
        return Err(invalid(
            Grants,
            "a confidential client may hold only authorization_code, refresh_token, token-exchange and \
             client_credentials",
        ));
    }
    if !confidential && grants.iter().any(|g| g == grant_types::CLIENT_CREDENTIALS) {
        return Err(invalid(
            Grants,
            "only a confidential client may hold client_credentials",
        ));
    }
    let audience = spec.audience.trim();
    let audience = if audience.is_empty() { SWAROG_AUDIENCE } else { audience };
    if audience.len() > MAX_AUDIENCE_BYTES {
        return Err(invalid(Audience, format!("at most {MAX_AUDIENCE_BYTES} bytes")));
    }
    if is_web_audience(audience) {
        return Err(invalid(
            Audience,
            "an http:// or https:// audience belongs to a resource server",
        ));
    }
    let default_audience = spec
        .default_audience
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty());
    if let Some(default) = default_audience {
        if !grants.iter().any(|g| g == grant_types::CLIENT_CREDENTIALS) {
            return Err(invalid(
                DefaultAudience,
                "only a confidential client holding client_credentials takes a default audience",
            ));
        }
        if !exact_audience(default) {
            return Err(invalid(
                DefaultAudience,
                format!("at most {MAX_RESOURCE_AUDIENCE_BYTES} bytes, with no control character"),
            ));
        }
    }
    let redirect_uris = listed_items(&spec.redirect_uris);
    if redirect_uris.len() > MAX_REDIRECT_URIS {
        return Err(invalid(RedirectUris, format!("at most {MAX_REDIRECT_URIS}")));
    }
    if let Some(refusal) = redirect_uris.iter().find_map(|u| redirect_uri_refusal(u)) {
        return Err(invalid(RedirectUris, refusal));
    }
    if redirect_uris.is_empty() && grants.iter().any(|g| g == grant_types::AUTHORIZATION_CODE) {
        return Err(invalid(
            RedirectUris,
            "authorization_code needs at least one redirect URI",
        ));
    }
    let root_domains = listed_items(&spec.root_domains);
    if root_domains.len() > MAX_ROOT_DOMAINS {
        return Err(invalid(RootDomains, format!("at most {MAX_ROOT_DOMAINS}")));
    }
    if let Some(refusal) = root_domains.iter().find_map(|d| root_domain_refusal(d)) {
        return Err(invalid(RootDomains, refusal));
    }
    if let Some(unknown) = spec.scopes.iter().find(|s| !scopes::ALL.contains(&s.as_str())) {
        return Err(invalid(Scopes, format!("{unknown:?} is not a scope")));
    }
    let scopes = canonical_scopes(&spec.scopes);
    let device_code_ttl_secs = spec.device_code_ttl_secs.unwrap_or(DEFAULT_DEVICE_CODE_TTL_SECS);
    if !device_code_ttl_within(device_code_ttl_secs) {
        return Err(invalid(DeviceCodeTtl, device_code_ttl_bounds()));
    }
    let mut conn = store.pool.acquire().await?;
    if let Some(default) = default_audience {
        if let Some(why) = store.audience_refusal_tx(&mut conn, default).await? {
            return Err(invalid(DefaultAudience, format!("{default:?} is {why}")));
        }
    }
    let longest = tokens
        .longest_token_bytes(&mut conn, audience, &root_domains)
        .await
        .map_err(ClientRefusal::Failed)?;
    drop(conn);
    if longest > MAX_ACCESS_TOKEN_BYTES {
        let field = if root_domains.is_empty() { Audience } else { RootDomains };
        return Err(invalid(
            field,
            format!("its tokens can be {longest} bytes, over the {MAX_ACCESS_TOKEN_BYTES} a verifier accepts"),
        ));
    }
    let client_secret = confidential.then(secret::new_client_secret);
    let digest = client_secret.as_deref().map(secret::digest);
    let new = NewClient {
        display_name: display,
        grants: &grants,
        audience,
        default_audience,
        redirect_uris: &redirect_uris,
        root_domains: &root_domains,
        scopes: &scopes,
        secret_digest: digest.as_deref(),
        device_code_ttl_secs,
    };
    let client_id = store.insert_client(&new).await?;
    Ok(CreatedClient {
        client_id,
        client_secret,
    })
}

/// The issuer's token signer outside a running module, for an operator tool. It signs with the
/// signing key a server's migrate created.
pub struct TokenSigner(Tokens);

impl TokenSigner {
    /// The signer of `issuer` (the value of `ACCOUNTS_OIDC_ISSUER`) whose keys open under `kek` (the
    /// value of `ACCOUNTS_SIGNING_KEK`); each is required.
    pub fn new(pool: PgPool, issuer: Option<OsString>, kek: Option<OsString>) -> anyhow::Result<TokenSigner> {
        if issuer.is_none() {
            anyhow::bail!("{ISSUER_ENV} is required: the issuer accounts runs with");
        }
        let issuer = signing_keys::oidc_issuer(issuer)?;
        let kek = signing_keys::required_kek(kek)?;
        Ok(TokenSigner(Tokens::new(
            pool,
            crate::SIGNING_KEYS_SCHEMA,
            issuer,
            Arc::new(OnceLock::from(kek)),
        )))
    }
}

/// [`create`] for an operator tool.
pub async fn create_client(
    pool: &PgPool,
    signer: &TokenSigner,
    spec: &NewClientSpec,
) -> Result<CreatedClient, ClientRefusal> {
    create(&Store { pool: pool.clone() }, &signer.0, spec).await
}

/// The audience of the tokens of the client `client_id`, `None` when no such client exists; for an
/// operator tool, which reports a client created with another audience instead of editing it.
pub async fn client_audience(pool: &PgPool, client_id: &str) -> sqlx::Result<Option<String>> {
    Ok(Store { pool: pool.clone() }
        .client(client_id)
        .await?
        .map(|row| row.audience))
}

/// Inserts the dev clients when absent; an existing row, operator edits included, is kept.
/// Both rows are public (no secret digest) with audience `swarog`.
pub(crate) async fn seed_dev_client<'e, E: sqlx::PgExecutor<'e>>(db: E) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO accounts.oidc_clients (client_id, display_name, grant_types, audience) \
         VALUES ($1, $2, $3, $7), ($4, $5, $6, $7) ON CONFLICT (client_id) DO NOTHING",
    )
    .bind(DEV_GAME_CLIENT_ID)
    .bind("Dev game")
    .bind(DEFAULT_GRANTS.as_slice())
    .bind(DEV_TRACKER_CLIENT_ID)
    .bind("Tracker CLI")
    .bind(DEV_TRACKER_GRANTS.as_slice())
    .bind(SWAROG_AUDIENCE)
    .execute(db)
    .await?;
    Ok(())
}

/// The seed `migrate` runs: the dev clients when `on` (`ACCOUNTS_DEV_SEED` read at init),
/// nothing otherwise.
pub(crate) async fn migrate_dev_seed<'e, E: sqlx::PgExecutor<'e>>(on: bool, db: E) -> sqlx::Result<()> {
    if on {
        seed_dev_client(db).await?;
    }
    Ok(())
}

/// The grant a mint through identity `provider` needs its client to list; `None` when the
/// client only has to exist, since the provider itself proves who the user is.
pub(crate) fn grant_for_provider(provider: &str) -> Option<&'static str> {
    match provider {
        providers::PASSWORD => Some(grant_types::PASSWORD),
        providers::GUEST => Some(grant_types::GUEST),
        _ => None,
    }
}

/// What [`Store::client_allows_tx`] found a mint may issue beyond its access token.
pub(crate) struct MintGrants {
    /// The client lists `refresh_token`, so the mint also issues a refresh token.
    pub(crate) refresh_token: bool,
}

/// What `/token` authenticates a client against.
pub(crate) struct TokenClient {
    pub(crate) client_id: String,
    pub(crate) grant_types: Vec<String>,
    /// `None` for a public client.
    pub(crate) secret_digest: Option<String>,
    /// The `aud` of the access tokens minted for this client.
    pub(crate) audience: String,
    /// The audience a `client_credentials` request naming no target gets.
    pub(crate) default_audience: Option<String>,
}

type TokenClientTuple = (String, Vec<String>, Option<String>, String, Option<String>);

/// The client a token family was minted for.
pub(crate) struct FamilyClient {
    pub(crate) client_id: String,
    pub(crate) confidential: bool,
    /// The client lists the grant asked about.
    pub(crate) lists_grant: bool,
}

impl Store {
    /// Every client, newest first.
    pub(crate) async fn clients(&self) -> sqlx::Result<Vec<ClientRow>> {
        let rows: Vec<ClientTuple> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {CLIENT_COLUMNS} FROM accounts.oidc_clients ORDER BY created_at DESC, client_id"
        )))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(client_row).collect())
    }

    pub(crate) async fn client(&self, client_id: &str) -> sqlx::Result<Option<ClientRow>> {
        let row: Option<ClientTuple> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {CLIENT_COLUMNS} FROM accounts.oidc_clients WHERE client_id = $1"
        )))
        .bind(client_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(client_row))
    }

    /// The display names of the clients in `ids` in one statement, keyed by client id; an id
    /// naming no client is absent.
    pub(crate) async fn client_names(&self, ids: &[String]) -> sqlx::Result<Vec<(String, String)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as("SELECT client_id, display_name FROM accounts.oidc_clients WHERE client_id = ANY($1::text[])")
            .bind(ids)
            .fetch_all(&self.pool)
            .await
    }

    /// The [`accountsapi::ClientSummary`] of `client_id`, `None` when no row names it (a deleted
    /// client's row is gone).
    pub(crate) async fn client_summary(&self, client_id: &str) -> sqlx::Result<Option<accountsapi::ClientSummary>> {
        let row: Option<(String, String, bool)> = sqlx::query_as(
            "SELECT client_id, display_name, secret_digest IS NOT NULL \
             FROM accounts.oidc_clients WHERE client_id = $1",
        )
        .bind(client_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(
            row.map(|(client_id, display_name, confidential)| accountsapi::ClientSummary {
                client_id,
                display_name,
                confidential,
            }),
        )
    }

    pub(crate) async fn token_client(&self, client_id: &str) -> sqlx::Result<Option<TokenClient>> {
        let row: Option<TokenClientTuple> = sqlx::query_as(
            "SELECT client_id, grant_types, secret_digest, audience, default_audience \
             FROM accounts.oidc_clients WHERE client_id = $1",
        )
        .bind(client_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(client_id, grant_types, secret_digest, audience, default_audience)| TokenClient {
                client_id,
                grant_types,
                secret_digest,
                audience,
                default_audience,
            },
        ))
    }

    /// A new client under a generated id, which it returns.
    pub(crate) async fn insert_client(&self, new: &NewClient<'_>) -> sqlx::Result<String> {
        let client_id = new_client_id();
        sqlx::query(
            "INSERT INTO accounts.oidc_clients \
               (client_id, display_name, grant_types, audience, redirect_uris, root_domains, scopes, secret_digest, \
                device_code_ttl_secs, default_audience) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(&client_id)
        .bind(new.display_name)
        .bind(new.grants)
        .bind(new.audience)
        .bind(new.redirect_uris)
        .bind(new.root_domains)
        .bind(new.scopes)
        .bind(new.secret_digest)
        .bind(new.device_code_ttl_secs)
        .bind(new.default_audience)
        .execute(&self.pool)
        .await?;
        Ok(client_id)
    }

    /// Sets the device code lifetime of `client_id`; `false` when no such client exists.
    pub(crate) async fn set_device_code_ttl(&self, client_id: &str, secs: i32) -> sqlx::Result<bool> {
        let done = sqlx::query("UPDATE accounts.oidc_clients SET device_code_ttl_secs = $2 WHERE client_id = $1")
            .bind(client_id)
            .bind(secs)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    /// What a mint for `client_id` may issue: `None` unless it names a client listing
    /// `grant` (any client for `None`) that is confidential for `client_credentials`, else public
    /// or `grant` is `authorization_code` or `token-exchange`; else whether that client also lists
    /// `refresh_token`, read in the same statement. Takes the row FOR KEY SHARE on the caller's tx,
    /// so a delete of that client waits for the mint.
    pub(crate) async fn client_allows_tx(
        &self,
        conn: &mut PgConnection,
        client_id: &str,
        grant: Option<&str>,
    ) -> sqlx::Result<Option<MintGrants>> {
        let row: Option<(bool,)> = sqlx::query_as(
            "SELECT $3 = ANY(grant_types) FROM accounts.oidc_clients \
              WHERE client_id = $1 AND ($2::text IS NULL OR $2 = ANY(grant_types)) \
                AND CASE WHEN $2 = $5 THEN secret_digest IS NOT NULL \
                    ELSE (secret_digest IS NULL OR $2 = $4 OR $2 = $6) END \
                FOR KEY SHARE",
        )
        .bind(client_id)
        .bind(grant)
        .bind(REFRESH_TOKEN)
        .bind(AUTHORIZATION_CODE)
        .bind(CLIENT_CREDENTIALS)
        .bind(TOKEN_EXCHANGE)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|(refresh_token,)| MintGrants { refresh_token }))
    }

    /// Why no minted resource server token may carry `audience`, read on the caller's tx: it is
    /// [`SWAROG_AUDIENCE`] or the audience of some client's tokens, so it would pass the gateway's
    /// or a relying party's audience check, or it is not a web audience ([`is_web_audience`]), which
    /// no client may carry; `None` when a token may carry it.
    pub(crate) async fn audience_refusal_tx(
        &self,
        conn: &mut PgConnection,
        audience: &str,
    ) -> sqlx::Result<Option<&'static str>> {
        if audience == SWAROG_AUDIENCE || self.client_audience_tx(conn, audience).await? {
            return Ok(Some("the audience of a client's tokens"));
        }
        if !is_web_audience(audience) {
            return Ok(Some("not a web audience"));
        }
        Ok(None)
    }

    /// Whether some client's tokens carry `audience`, read on the caller's tx.
    pub(crate) async fn client_audience_tx(&self, conn: &mut PgConnection, audience: &str) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts.oidc_clients WHERE audience = $1)")
            .bind(audience)
            .fetch_one(&mut *conn)
            .await
    }

    /// The client of family `family_id`, and whether it lists `grant`; `None` for no family.
    pub(crate) async fn family_client_tx(
        &self,
        conn: &mut PgConnection,
        family_id: &str,
        grant: &str,
    ) -> sqlx::Result<Option<FamilyClient>> {
        let row: Option<(String, bool, bool)> = sqlx::query_as(
            "SELECT c.client_id, c.secret_digest IS NOT NULL, $2 = ANY(c.grant_types) \
               FROM accounts.token_families f \
               JOIN accounts.oidc_clients c ON c.client_id = f.client_id \
              WHERE f.id = $1::uuid",
        )
        .bind(family_id)
        .bind(grant)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|(client_id, confidential, lists_grant)| FamilyClient {
            client_id,
            confidential,
            lists_grant,
        }))
    }

    /// Whether a row was deleted. Lock order: the client row first, so no login adds a
    /// family under it after the next lock, then its families in ascending id (the order of
    /// [`Store::kill_user_families_tx`]), then one client revocation and the delete, whose
    /// cascade takes the families.
    pub(crate) async fn delete_client_tx(&self, conn: &mut PgConnection, client_id: &str) -> sqlx::Result<bool> {
        let found: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM accounts.oidc_clients WHERE client_id = $1 FOR UPDATE")
                .bind(client_id)
                .fetch_optional(&mut *conn)
                .await?;
        if found.is_none() {
            return Ok(false);
        }
        sqlx::query("SELECT 1 FROM accounts.token_families WHERE client_id = $1 ORDER BY id FOR UPDATE")
            .bind(client_id)
            .execute(&mut *conn)
            .await?;
        self.insert_revocation_tx(conn, Revocation::Client(client_id)).await?;
        sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
            .bind(client_id)
            .execute(&mut *conn)
            .await?;
        Ok(true)
    }
}

#[cfg(test)]
#[path = "clients_tests.rs"]
mod tests;
