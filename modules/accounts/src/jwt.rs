//! Access tokens, ES256 JWTs signed with a live key of `signing_keys` (a user's, a token
//! exchange's and a service client's), and their verification against the live keys and the
//! unexpired revocations.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use accountsapi::{
    Revoked, TokenStateSnapshot, ACCESS_EXP_LEEWAY, ACCESS_TOKEN_TYP, ACCESS_TTL_MINUTES, MAX_ACCESS_TOKEN_BYTES,
    MAX_CLIENT_ID_BYTES, MAX_HANDLE_BYTES, SWAROG_AUDIENCE,
};
use authzapi::{
    ResourceGrant, MAX_RESOURCE_ANSWER_JSON_BYTES, MAX_RESOURCE_ROOT_DOMAINS, MAX_RESOURCE_ROOT_DOMAINS_BYTES,
};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};

use crate::signing_keys::{self, Clock, SigningKek, SigningKeys, KEK_ENV};
use crate::store::MintedAccess;

/// How long the signer uses the signing key it read before reading it again.
pub(crate) const ACTIVE_KEY_CACHE_TTL: Duration = Duration::from_secs(60);

pub(crate) const ACCESS_TTL_SECS: i64 = ACCESS_TTL_MINUTES as i64 * 60;

/// The claims of one access token. `sid` is the token family's id, `aud` its client's
/// audience, `preferred_username` the user's handle; `root_domains` is present only when
/// the client lists some.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AccessClaims {
    pub(crate) iss: String,
    pub(crate) sub: String,
    pub(crate) aud: String,
    pub(crate) client_id: String,
    pub(crate) sid: String,
    pub(crate) iat: i64,
    pub(crate) exp: i64,
    pub(crate) jti: String,
    pub(crate) preferred_username: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) root_domains: Vec<String>,
    /// Present only on a token a token exchange mints: the one grant authz answered, in authz's
    /// serde shape, so [`MAX_RESOURCE_ANSWER_JSON_BYTES`] bounds it with `aud` as written here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) resources: Vec<ResourceGrant>,
}

/// The claims of one service token, which the `client_credentials` grant mints for a
/// confidential client itself: `sub` and `client_id` the client's id, `aud` the resource
/// server's audience, `root_domains` its root domains (absent when it declares none) and
/// `resources` the one grant authz answered, in authz's serde shape, or none (`[]`) on a
/// list-only token. No family and no handle.
/// Its audience, never a client's, keeps it from the gateway's verifier and `verify_access`;
/// only [`Tokens::verify_for`] takes it, for a resource server's own audience.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ServiceClaims {
    pub(crate) iss: String,
    pub(crate) sub: String,
    pub(crate) aud: String,
    pub(crate) iat: i64,
    pub(crate) exp: i64,
    pub(crate) client_id: String,
    pub(crate) is_service_account: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) root_domains: Vec<String>,
    pub(crate) resources: Vec<ResourceGrant>,
}

/// What authz answered a token request with: the resource server's audience and root domains and
/// the one grant of `authzapi::ResourceAccess::Granted`, which a minted token carries as is, or no
/// grant for a list-only service token (`authzapi::ResourceAccess::Listing`). A token exchange
/// mints only a Granted answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResourceAnswer {
    pub(crate) audience: String,
    pub(crate) root_domains: Vec<String>,
    pub(crate) grant: Option<ResourceGrant>,
}

/// The `typ` header of an id_token. Both access verifiers accept only [`ACCESS_TOKEN_TYP`], so
/// an id_token is never taken for an access token.
pub(crate) const ID_TOKEN_TYP: &str = "JWT";

/// The claims of one id_token (OIDC Core 1.0 section 2). `aud` is the client's id,
/// `auth_time` when the user logged in, `nonce` the authorization request's when it sent
/// one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IdClaims {
    pub(crate) iss: String,
    pub(crate) sub: String,
    pub(crate) aud: String,
    pub(crate) iat: i64,
    pub(crate) exp: i64,
    pub(crate) auth_time: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sid: Option<String>,
    pub(crate) preferred_username: String,
}

/// `(family_id, user_id, client_id, revoked_at_unix)` of one revoked subject.
type RevocationRow = (Option<String>, Option<String>, Option<String>, i64);

struct ActiveKey {
    kid: String,
    key: EncodingKey,
}

/// The issuer's access tokens: the signer, which reads its signing key at most once per
/// [`ACTIVE_KEY_CACHE_TTL`], and the verification state over the live keys and revocations.
pub(crate) struct Tokens {
    issuer: String,
    pool: PgPool,
    schema: String,
    kek: Arc<OnceLock<SigningKek>>,
    keys: Arc<SigningKeys>,
    now: Clock,
    active: tokio::sync::Mutex<Option<(Instant, Arc<ActiveKey>)>>,
}

impl Tokens {
    /// `schema` holds `signing_keys`; `kek` is filled by migrate before anything signs.
    pub(crate) fn new(pool: PgPool, schema: &str, issuer: String, kek: Arc<OnceLock<SigningKek>>) -> Tokens {
        Tokens::with_clock(pool, schema, issuer, kek, Arc::new(Instant::now))
    }

    pub(crate) fn with_clock(
        pool: PgPool,
        schema: &str,
        issuer: String,
        kek: Arc<OnceLock<SigningKek>>,
        now: Clock,
    ) -> Tokens {
        Tokens {
            keys: Arc::new(SigningKeys::with_clock(pool.clone(), schema, now.clone())),
            issuer,
            pool,
            schema: schema.to_string(),
            kek,
            now,
            active: tokio::sync::Mutex::new(None),
        }
    }

    /// The issuer URL: every token's `iss` and the base of the hosted endpoints' URIs.
    pub(crate) fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The live public keys, shared with the JWKS route so both read through one cache.
    pub(crate) fn keys(&self) -> Arc<SigningKeys> {
        self.keys.clone()
    }

    /// The claims of the token `minted` stamped in family `sid` for user `sub`.
    pub(crate) fn claims(&self, sub: &str, sid: &str, minted: &MintedAccess) -> AccessClaims {
        AccessClaims {
            iss: self.issuer.clone(),
            sub: sub.to_string(),
            aud: minted.audience.clone(),
            client_id: minted.client_id.clone(),
            sid: sid.to_string(),
            iat: minted.iat,
            exp: minted.iat.saturating_add(ACCESS_TTL_SECS),
            jti: crate::store::new_token(),
            preferred_username: minted.handle.clone(),
            root_domains: minted.root_domains.clone(),
            resources: Vec::new(),
        }
    }

    /// The claims of the token a token exchange mints at `now` (Unix seconds) from `subject`,
    /// an access token of this issuer: `aud`, `root_domains` and `resources` (`[grant]`) from
    /// `answer`, the subject's user, client, family and handle, and an `exp` never past the
    /// subject's.
    fn resource_claims(&self, subject: &AccessClaims, answer: ResourceAnswer, now: i64) -> AccessClaims {
        AccessClaims {
            iss: self.issuer.clone(),
            sub: subject.sub.clone(),
            aud: answer.audience,
            client_id: subject.client_id.clone(),
            sid: subject.sid.clone(),
            iat: now,
            exp: subject.exp.min(now.saturating_add(ACCESS_TTL_SECS)),
            jti: crate::store::new_token(),
            preferred_username: subject.preferred_username.clone(),
            root_domains: answer.root_domains,
            resources: answer.grant.into_iter().collect(),
        }
    }

    /// Signs [`Tokens::resource_claims`] with the signing key read on `conn` and answers the
    /// token with its claims. It refuses an `answer` whose `serde_json` forms are over
    /// [`MAX_RESOURCE_ANSWER_JSON_BYTES`] together, before signing, and a signed token over
    /// [`MAX_ACCESS_TOKEN_BYTES`]: authz promises answers within the first, so only an authz of
    /// another build answers past it.
    pub(crate) async fn mint_resource(
        &self,
        conn: &mut PgConnection,
        subject: &AccessClaims,
        answer: ResourceAnswer,
        now: i64,
    ) -> anyhow::Result<(String, AccessClaims)> {
        answer_within_bound(&answer)?;
        let claims = self.resource_claims(subject, answer, now);
        let token = self.sign(conn, &claims).await?;
        signed_within_cap("resource", &token)?;
        Ok((token, claims))
    }

    pub(crate) async fn mint_pat_resource(
        &self,
        conn: &mut PgConnection,
        params: PatMintParams<'_>,
        answer: ResourceAnswer,
    ) -> anyhow::Result<(String, AccessClaims)> {
        answer_within_bound(&answer)?;
        let claims = AccessClaims {
            iss: self.issuer.clone(),
            sub: params.user_id.to_string(),
            aud: answer.audience,
            client_id: params.client_id.to_string(),
            sid: params.pat_id.to_string(),
            iat: params.now,
            exp: params
                .pat_expires_at_unix
                .min(params.now.saturating_add(ACCESS_TTL_SECS)),
            jti: crate::store::new_token(),
            preferred_username: params.handle.to_string(),
            root_domains: answer.root_domains,
            resources: answer.grant.into_iter().collect(),
        };
        let token = self.sign(conn, &claims).await?;
        signed_within_cap("resource", &token)?;
        Ok((token, claims))
    }

    /// The claims of the service token client `client_id` gets at `now` (Unix seconds): `aud`,
    /// `root_domains` and `resources` (`[grant]`, or `[]` with no grant) from `answer`, living
    /// [`ACCESS_TTL_SECS`].
    fn service_claims(&self, client_id: &str, answer: ResourceAnswer, now: i64) -> ServiceClaims {
        ServiceClaims {
            iss: self.issuer.clone(),
            sub: client_id.to_string(),
            aud: answer.audience,
            iat: now,
            exp: now.saturating_add(ACCESS_TTL_SECS),
            client_id: client_id.to_string(),
            is_service_account: true,
            root_domains: answer.root_domains,
            resources: answer.grant.into_iter().collect(),
        }
    }

    /// Signs [`Tokens::service_claims`] as `typ` [`ACCESS_TOKEN_TYP`] with the signing key read on
    /// `conn` and answers the token with its claims, under the bounds of [`Tokens::mint_resource`].
    pub(crate) async fn mint_service(
        &self,
        conn: &mut PgConnection,
        client_id: &str,
        answer: ResourceAnswer,
        now: i64,
    ) -> anyhow::Result<(String, ServiceClaims)> {
        answer_within_bound(&answer)?;
        let claims = self.service_claims(client_id, answer, now);
        let token = self.sign_typed(conn, ACCESS_TOKEN_TYP, &claims).await?;
        signed_within_cap("service", &token)?;
        Ok((token, claims))
    }

    /// Signs access token `claims` as `typ` [`ACCESS_TOKEN_TYP`] with the signing key.
    pub(crate) async fn sign(&self, conn: &mut PgConnection, claims: &AccessClaims) -> anyhow::Result<String> {
        self.sign_typed(conn, ACCESS_TOKEN_TYP, claims).await
    }

    /// Signs `claims` as `typ` with the signing key. A cache refresh reads the key on `conn`,
    /// never on a second pool connection: a mint signing inside its transaction passes that
    /// transaction's connection, so it cannot wait on the pool while holding one of its own.
    pub(crate) async fn sign_typed<C: Serialize>(
        &self,
        conn: &mut PgConnection,
        typ: &str,
        claims: &C,
    ) -> anyhow::Result<String> {
        let active = self.active_key(conn).await?;
        let mut header = Header::new(Algorithm::ES256);
        header.typ = Some(typ.to_string());
        header.kid = Some(active.kid.clone());
        Ok(jsonwebtoken::encode(&header, claims, &active.key)?)
    }

    async fn active_key(&self, conn: &mut PgConnection) -> anyhow::Result<Arc<ActiveKey>> {
        let mut cached = self.active.lock().await;
        let now = (self.now)();
        if let Some((read_at, key)) = cached.as_ref() {
            if now.saturating_duration_since(*read_at) < ACTIVE_KEY_CACHE_TTL {
                return Ok(key.clone());
            }
        }
        let key = Arc::new(self.read_active_key(conn).await?);
        *cached = Some((now, key.clone()));
        Ok(key)
    }

    /// The key the signer uses: the newest `active` or `retiring` key whose `created_at` is at
    /// least [`signing_keys::PUBLISH_WINDOW`] old, so every verifier holds it before a token
    /// carries its `kid`; the oldest live key when none is that old yet (a first boot). The age
    /// is measured at this statement, not at the start of a caller's longer transaction.
    async fn read_active_key(&self, conn: &mut PgConnection) -> anyhow::Result<ActiveKey> {
        let kek = self
            .kek
            .get()
            .ok_or_else(|| anyhow::anyhow!("accounts: sign before migrate resolved {KEK_ENV}"))?;
        let (kid, sealed, nonce): (String, Vec<u8>, Vec<u8>) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT kid, sealed_key, nonce FROM {}.signing_keys \
             WHERE status IN ('active', 'retiring') \
             ORDER BY created_at <= statement_timestamp() - make_interval(secs => $1) DESC, \
             CASE WHEN created_at <= statement_timestamp() - make_interval(secs => $1) \
             THEN created_at END \
             DESC NULLS LAST, created_at, kid LIMIT 1",
            self.schema
        )))
        .bind(signing_keys::PUBLISH_WINDOW.as_secs_f64())
        .fetch_one(conn)
        .await?;
        let der = signing_keys::open(kek, &kid, &nonce, &sealed)
            .ok_or_else(|| anyhow::anyhow!("accounts: the signing key {kid} does not open under {KEK_ENV}"))?;
        Ok(ActiveKey {
            kid,
            key: EncodingKey::from_ec_der(&der),
        })
    }

    /// Rotates the signing key ([`signing_keys::rotate_signing_key`]): a new `active` key, the
    /// old one `retiring`. The old key keeps signing until the new one is
    /// [`signing_keys::PUBLISH_WINDOW`] old. Errors before migrate resolved the KEK, on a table
    /// without exactly one active key (each a [`signing_keys::RotateRefusal`]), and on a
    /// database failure.
    pub(crate) async fn rotate_signing_key(&self) -> anyhow::Result<signing_keys::Rotated> {
        let kek = self.kek.get().ok_or(signing_keys::RotateRefusal::KekUnresolved)?;
        signing_keys::rotate_signing_key(&self.pool, &self.schema, kek).await
    }

    /// Retires the `retiring` keys past [`signing_keys::RETIRE_AFTER`] on `conn`.
    pub(crate) async fn retire_signing_keys(&self, conn: &mut PgConnection) -> sqlx::Result<u64> {
        signing_keys::retire_signing_keys(conn, &self.schema).await
    }

    /// The length of the longest token this issuer signs for a client of `audience` and
    /// `root_domains`: the longest user id, client id and JSON-escaped handle. Reads a stale
    /// signing key on `conn`.
    pub(crate) async fn longest_token_bytes(
        &self,
        conn: &mut PgConnection,
        audience: &str,
        root_domains: &[String],
    ) -> anyhow::Result<usize> {
        Ok(self
            .sign(conn, &self.longest_claims(audience, root_domains))
            .await?
            .len())
    }

    pub(crate) fn longest_claims(&self, audience: &str, root_domains: &[String]) -> AccessClaims {
        let uuid = "ffffffff-ffff-ffff-ffff-ffffffffffff";
        let minted = MintedAccess {
            client_id: "x".repeat(MAX_CLIENT_ID_BYTES),
            iat: i64::MAX - ACCESS_TTL_SECS,
            audience: audience.to_string(),
            root_domains: root_domains.to_vec(),
            // serde_json escapes U+0001 in six bytes, its widest escape (serde_json 1.0.150
            // src/ser.rs:2142-2150).
            handle: "\u{1}".repeat(MAX_HANDLE_BYTES),
        };
        self.claims(uuid, uuid, &minted)
    }

    /// The longest claims of a token a token exchange mints for an answer whose audience, root
    /// domains and grant `serde_json` forms are `answer_bytes` together: the longest subject and
    /// [`longest_answer`] of `answer_bytes`. A signed token's length follows its claims' JSON
    /// length alone, so these sign as long as any answer of `answer_bytes`. It reads no resource
    /// server, so no declared row bears on it.
    pub(crate) fn longest_resource_claims(&self, answer_bytes: usize) -> AccessClaims {
        self.resource_claims(
            &self.longest_claims("", &[]),
            longest_answer(answer_bytes),
            i64::MAX - ACCESS_TTL_SECS,
        )
    }

    /// The longest claims of a service token for an answer whose audience, root domains and grant
    /// `serde_json` forms are `answer_bytes` together: the longest client id and
    /// [`longest_answer`] of `answer_bytes`.
    pub(crate) fn longest_service_claims(&self, answer_bytes: usize) -> ServiceClaims {
        let client_id = "x".repeat(MAX_CLIENT_ID_BYTES);
        self.service_claims(&client_id, longest_answer(answer_bytes), i64::MAX - ACCESS_TTL_SECS)
    }

    /// Fails when an access token of this issuer can be over [`MAX_ACCESS_TOKEN_BYTES`]: for a
    /// client of the default [`SWAROG_AUDIENCE`] and no root domains, for a token exchange's or a
    /// service token within authz's answer bound ([`Tokens::longest_resource_claims`] and
    /// [`Tokens::longest_service_claims`] of [`MAX_RESOURCE_ANSWER_JSON_BYTES`]), or for any client
    /// stored in `oidc_clients`, read on `conn`.
    pub(crate) async fn check_token_size(&self, conn: &mut PgConnection) -> anyhow::Result<()> {
        let len = self.longest_token_bytes(conn, SWAROG_AUDIENCE, &[]).await?;
        if len > MAX_ACCESS_TOKEN_BYTES {
            anyhow::bail!(
                "accounts: an access token for issuer {} can be {len} bytes, over the {MAX_ACCESS_TOKEN_BYTES} \
                 a verifier accepts. Remedy: a shorter ACCOUNTS_OIDC_ISSUER.",
                self.issuer
            );
        }
        let worst = self.longest_resource_claims(MAX_RESOURCE_ANSWER_JSON_BYTES);
        let len = self.sign(conn, &worst).await?.len();
        if len > MAX_ACCESS_TOKEN_BYTES {
            anyhow::bail!(
                "accounts: a token exchange's token for issuer {} can be {len} bytes, over the \
                 {MAX_ACCESS_TOKEN_BYTES} a verifier accepts. Remedy: a shorter ACCOUNTS_OIDC_ISSUER.",
                self.issuer
            );
        }
        let worst = self.longest_service_claims(MAX_RESOURCE_ANSWER_JSON_BYTES);
        let len = self.sign_typed(conn, ACCESS_TOKEN_TYP, &worst).await?.len();
        if len > MAX_ACCESS_TOKEN_BYTES {
            anyhow::bail!(
                "accounts: a service token for issuer {} can be {len} bytes, over the {MAX_ACCESS_TOKEN_BYTES} \
                 a verifier accepts. Remedy: a shorter ACCOUNTS_OIDC_ISSUER.",
                self.issuer
            );
        }
        let clients: Vec<(String, String, Vec<String>)> =
            sqlx::query_as("SELECT client_id, audience, root_domains FROM accounts.oidc_clients ORDER BY client_id")
                .fetch_all(&mut *conn)
                .await?;
        for (client_id, audience, root_domains) in clients {
            let len = self.longest_token_bytes(conn, &audience, &root_domains).await?;
            if len > MAX_ACCESS_TOKEN_BYTES {
                anyhow::bail!(
                    "accounts: an access token for client {client_id} can be {len} bytes, over the \
                     {MAX_ACCESS_TOKEN_BYTES} a verifier accepts. Remedy: delete the client and create it \
                     again with a shorter audience or fewer root domains."
                );
            }
        }
        Ok(())
    }

    /// The issuer, the live keys and every revocation that can still refuse an unexpired
    /// token; a subject's several cut-offs fold into its latest.
    pub(crate) async fn snapshot(&self) -> anyhow::Result<TokenStateSnapshot> {
        let keys = self.keys.jwks().await?.keys.clone();
        let rows: Vec<RevocationRow> = sqlx::query_as(
            "SELECT family_id::text, user_id::text, client_id, \
                    ceil(extract(epoch FROM max(revoked_at)))::bigint \
               FROM accounts.token_revocations WHERE expires_at > now() \
              GROUP BY family_id, user_id, client_id ORDER BY 1, 2, 3",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut snapshot = TokenStateSnapshot {
            issuer: self.issuer.clone(),
            keys,
            ..Default::default()
        };
        for (family, user, client, revoked_at_unix) in rows {
            match (family, user, client) {
                (Some(family), _, _) => snapshot.revoked_families.push(family),
                (None, Some(id), _) => snapshot.revoked_users.push(Revoked { id, revoked_at_unix }),
                (None, None, Some(id)) => snapshot.revoked_clients.push(Revoked { id, revoked_at_unix }),
                (None, None, None) => {}
            }
        }
        Ok(snapshot)
    }
}

pub(crate) struct PatMintParams<'a> {
    pub(crate) user_id: &'a str,
    pub(crate) pat_id: &'a str,
    pub(crate) client_id: &'a str,
    pub(crate) handle: &'a str,
    pub(crate) pat_expires_at_unix: i64,
    pub(crate) now: i64,
}

pub(crate) struct IdClaimsParams<'a> {
    pub(crate) sub: &'a str,
    pub(crate) client_id: &'a str,
    pub(crate) iat: i64,
    pub(crate) auth_time: i64,
    pub(crate) nonce: Option<&'a str>,
    pub(crate) sid: Option<&'a str>,
    pub(crate) handle: &'a str,
}

impl Tokens {
    /// The claims of the id_token issued to `client_id` at `iat` for user `sub` of `handle`,
    /// who logged in at `auth_time`. It lives as long as an access token.
    pub(crate) fn id_claims(&self, params: IdClaimsParams<'_>) -> IdClaims {
        IdClaims {
            iss: self.issuer.clone(),
            sub: params.sub.to_string(),
            aud: params.client_id.to_string(),
            iat: params.iat,
            exp: params.iat.saturating_add(ACCESS_TTL_SECS),
            auth_time: params.auth_time,
            nonce: params.nonce.map(str::to_string),
            sid: params.sid.map(str::to_string),
            preferred_username: params.handle.to_string(),
        }
    }

    /// Signs id_token `claims` as `typ` [`ID_TOKEN_TYP`] with the signing key, read on `conn`.
    pub(crate) async fn sign_id(&self, conn: &mut PgConnection, claims: &IdClaims) -> anyhow::Result<String> {
        self.sign_typed(conn, ID_TOKEN_TYP, claims).await
    }
}

impl Tokens {
    /// The claims of `token` when [`Tokens::verify_against`] accepts it under the current
    /// [`Tokens::snapshot`]; `Err` only when the keys or revocations cannot be read.
    pub(crate) async fn verify_access(&self, token: &str) -> anyhow::Result<Option<AccessClaims>> {
        if token.len() > MAX_ACCESS_TOKEN_BYTES {
            return Ok(None);
        }
        let snapshot = self.snapshot().await?;
        Ok(Tokens::verify_against(&snapshot, token, Tokens::unix_now()))
    }

    /// The claims of `token` when it is an ES256 `at+jwt` signed by a key of this issuer for
    /// `audience`, whatever its expiry or revocation: what `/revoke` needs, since revoking
    /// an expired or already revoked token's family is harmless. `Err` only when the keys
    /// cannot be read.
    pub(crate) async fn verify_signed(&self, token: &str, audience: &str) -> anyhow::Result<Option<AccessClaims>> {
        if token.len() > MAX_ACCESS_TOKEN_BYTES {
            return Ok(None);
        }
        let keys = self.keys.jwks().await?.keys.clone();
        let snapshot = TokenStateSnapshot {
            issuer: self.issuer.clone(),
            keys,
            ..Default::default()
        };
        Ok(Tokens::decode_signed(&snapshot, token, audience))
    }

    /// The claims of `token` when a token exchange at `now` (Unix seconds) may take it as its
    /// subject: an ES256 `at+jwt` of this issuer for `audience`, strictly before its `exp` (no
    /// leeway, so no token is minted already expired), with no `resources` (a minted token is
    /// never a subject), and not refused by a revocation ([`Tokens::cut_off`]). `Err` only when
    /// the keys or revocations cannot be read.
    pub(crate) async fn verify_subject(
        &self,
        token: &str,
        audience: &str,
        now: i64,
    ) -> anyhow::Result<Option<AccessClaims>> {
        if token.len() > MAX_ACCESS_TOKEN_BYTES {
            return Ok(None);
        }
        let snapshot = self.snapshot().await?;
        Ok(Tokens::decode_signed(&snapshot, token, audience)
            .filter(|claims| now < claims.exp && claims.resources.is_empty() && !Tokens::cut_off(&snapshot, claims)))
    }

    /// The claims of `token` when it is an ES256 `at+jwt` signed by a key of `snapshot`, of
    /// its issuer and the Swarog audience, not past `exp` by more than [`ACCESS_EXP_LEEWAY`]
    /// at `now` (Unix seconds), and not refused by a revocation.
    pub(crate) fn verify_against(snapshot: &TokenStateSnapshot, token: &str, now: i64) -> Option<AccessClaims> {
        let claims = Tokens::decode_signed(snapshot, token, SWAROG_AUDIENCE)?;
        if now > claims.exp.saturating_add(ACCESS_EXP_LEEWAY.as_secs() as i64) {
            return None;
        }
        if Tokens::cut_off(snapshot, &claims) {
            return None;
        }
        Some(claims)
    }

    /// What `token` verifies as for a resource server of `audiences` under `snapshot` at `now`
    /// (Unix seconds): an ES256 `at+jwt` signed by a key of `snapshot`, of its issuer and one
    /// of `audiences`, not past `exp` by more than [`ACCESS_EXP_LEEWAY`]. A token with
    /// `is_service_account` set decodes as [`ServiceClaims`] and only its client's cut-off
    /// refuses it; any other decodes as [`AccessClaims`] and [`Tokens::cut_off`] refuses it.
    /// Whether its user or client still exists is the caller's check.
    pub(crate) fn verify_for(
        snapshot: &TokenStateSnapshot,
        token: &str,
        audiences: &[String],
        now: i64,
    ) -> Option<Verified> {
        let claims: serde_json::Value = Tokens::decode_as(snapshot, token, audiences)?;
        let verified = if claims.get("is_service_account") == Some(&serde_json::Value::Bool(true)) {
            let claims: ServiceClaims = serde_json::from_value(claims).ok()?;
            if revoked_since(&snapshot.revoked_clients, &claims.client_id, claims.iat) {
                return None;
            }
            Verified::Client(claims)
        } else {
            let claims: AccessClaims = serde_json::from_value(claims).ok()?;
            if Tokens::cut_off(snapshot, &claims) {
                return None;
            }
            Verified::User(claims)
        };
        let exp = match &verified {
            Verified::User(claims) => claims.exp,
            Verified::Client(claims) => claims.exp,
        };
        (now <= exp.saturating_add(ACCESS_EXP_LEEWAY.as_secs() as i64)).then_some(verified)
    }

    /// Whether a revocation of `snapshot` refuses `claims`: its family is revoked, or its
    /// user or client was revoked at or after its `iat`.
    pub(crate) fn cut_off(snapshot: &TokenStateSnapshot, claims: &AccessClaims) -> bool {
        snapshot.revoked_families.contains(&claims.sid)
            || revoked_since(&snapshot.revoked_users, &claims.sub, claims.iat)
            || revoked_since(&snapshot.revoked_clients, &claims.client_id, claims.iat)
    }

    /// The claims of `token` when it is an ES256 `at+jwt` signed by a key of `snapshot`, of
    /// its issuer and `audience`; neither expiry nor revocation is checked.
    fn decode_signed(snapshot: &TokenStateSnapshot, token: &str, audience: &str) -> Option<AccessClaims> {
        Tokens::decode_as(snapshot, token, &[audience])
    }

    /// The claims of `token` as `C` when it is an ES256 `at+jwt` signed by a key of
    /// `snapshot`, of its issuer and one of `audiences`; neither expiry nor revocation is
    /// checked.
    fn decode_as<C: DeserializeOwned, A: ToString>(
        snapshot: &TokenStateSnapshot,
        token: &str,
        audiences: &[A],
    ) -> Option<C> {
        if token.len() > MAX_ACCESS_TOKEN_BYTES {
            return None;
        }
        let header = jsonwebtoken::decode_header(token).ok()?;
        if header.alg != Algorithm::ES256 || header.typ.as_deref() != Some(ACCESS_TOKEN_TYP) {
            return None;
        }
        let kid = header.kid?;
        let jwk = snapshot.keys.iter().find(|k| k.kid == kid)?;
        let key = DecodingKey::from_ec_components(&jwk.x, &jwk.y).ok()?;
        let mut validation = Validation::new(Algorithm::ES256);
        validation.set_issuer(&[&snapshot.issuer]);
        validation.set_audience(audiences);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_exp = false;
        Some(jsonwebtoken::decode::<C>(token, &key, &validation).ok()?.claims)
    }

    pub(crate) fn unix_now() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64)
    }
}

/// What [`Tokens::verify_for`] accepted: a user's token (a login or exchanged one) or a
/// service client's.
#[derive(Debug)]
pub(crate) enum Verified {
    User(AccessClaims),
    Client(ServiceClaims),
}

/// Whether `list` cuts off `id` for a token issued at `iat`: a revocation of `id` at or after
/// `iat`.
fn revoked_since(list: &[Revoked], id: &str, iat: i64) -> bool {
    list.iter().any(|r| r.id == id && iat <= r.revoked_at_unix)
}

/// The `serde_json` bytes of `answer`'s audience, root domains and grant (none when absent)
/// together, the measure [`MAX_RESOURCE_ANSWER_JSON_BYTES`] bounds.
pub(crate) fn answer_json_bytes(answer: &ResourceAnswer) -> usize {
    let json = |bytes: serde_json::Result<Vec<u8>>| bytes.map_or(usize::MAX, |json| json.len());
    json(serde_json::to_vec(&answer.audience))
        .saturating_add(json(serde_json::to_vec(&answer.root_domains)))
        .saturating_add(answer.grant.as_ref().map_or(0, |grant| json(serde_json::to_vec(grant))))
}

/// Refuses an `answer` whose `serde_json` forms are over [`MAX_RESOURCE_ANSWER_JSON_BYTES`]
/// together: authz promises answers within it, so only an authz of another build answers past it.
fn answer_within_bound(answer: &ResourceAnswer) -> anyhow::Result<()> {
    let answer_bytes = answer_json_bytes(answer);
    if answer_bytes > MAX_RESOURCE_ANSWER_JSON_BYTES {
        anyhow::bail!(
            "accounts: authz answered a resource audience, root domains and grant of {answer_bytes} JSON \
             bytes, over its {MAX_RESOURCE_ANSWER_JSON_BYTES}"
        );
    }
    Ok(())
}

/// The answer whose token is the longest of every answer of `answer_bytes` `serde_json` bytes: an
/// empty audience, [`MAX_RESOURCE_ROOT_DOMAINS`] root domains of [`MAX_RESOURCE_ROOT_DOMAINS_BYTES`]
/// together and a grant of the rest. A token writes non-empty root domains with their claim key and
/// empty ones not at all, and the grant takes whatever bytes the audience and domains leave, so
/// every answer with root domains signs as long as this one and every answer without them
/// shorter.
pub(crate) fn longest_answer(answer_bytes: usize) -> ResourceAnswer {
    let each = MAX_RESOURCE_ROOT_DOMAINS_BYTES / MAX_RESOURCE_ROOT_DOMAINS;
    let root_domains: Vec<String> = (0..MAX_RESOURCE_ROOT_DOMAINS)
        .map(|i| {
            let head = format!("d{i}.");
            format!("{head}{}", "a".repeat(each.saturating_sub(head.len())))
        })
        .collect();
    let mut answer = ResourceAnswer {
        audience: String::new(),
        root_domains,
        grant: None,
    };
    let taken = answer_json_bytes(&answer);
    answer.grant = Some(grant_of_bytes(answer_bytes.saturating_sub(taken)));
    answer
}

/// Refuses a signed `kind` token over [`MAX_ACCESS_TOKEN_BYTES`].
fn signed_within_cap(kind: &str, token: &str) -> anyhow::Result<()> {
    if token.len() > MAX_ACCESS_TOKEN_BYTES {
        anyhow::bail!(
            "accounts: a signed {kind} token of {} bytes, over the {MAX_ACCESS_TOKEN_BYTES} a verifier accepts",
            token.len()
        );
    }
    Ok(())
}

/// A grant whose `serde_json` form is `bytes` long (or its shortest, when `bytes` is less): no
/// action and an id of `x`s, which JSON writes as is. A signed token's length follows its
/// claims' JSON length alone, so this grant signs as long as any grant of `bytes`.
pub(crate) fn grant_of_bytes(bytes: usize) -> ResourceGrant {
    let empty = ResourceGrant {
        resource_id: String::new(),
        permission: Vec::new(),
    };
    let shortest = serde_json::to_vec(&empty).map_or(0, |json| json.len());
    ResourceGrant {
        resource_id: "x".repeat(bytes.saturating_sub(shortest)),
        permission: Vec::new(),
    }
}
