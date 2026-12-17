//! The OIDC signing keys: ES256 key pairs whose PKCS#8 private half is sealed with
//! AES-256-GCM under `ACCOUNTS_SIGNING_KEK` and stored in `accounts.signing_keys`.

use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

use accountsapi::PublicJwk;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use lifecycle::Ddl;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub const KEK_ENV: &str = "ACCOUNTS_SIGNING_KEK";
/// The env variable `accountsctl rotate-kek` reads the KEK it re-seals the keys under from.
pub const NEW_KEK_ENV: &str = "ACCOUNTS_SIGNING_KEK_NEW";
pub const ISSUER_ENV: &str = "ACCOUNTS_OIDC_ISSUER";

/// How long a JWKS read from the DB is served before a request reads the keys again.
pub(crate) const JWKS_CACHE_TTL: Duration = Duration::from_secs(60);

/// How old a key's `created_at` must be before the signer uses it: a verifier may hold a
/// snapshot up to [`accountsapi::TOKEN_STATE_MAX_AGE`] old, pulled through a JWKS read up to
/// [`JWKS_CACHE_TTL`] old, and never refreshes on an unknown `kid`; 30 s of margin on top.
pub(crate) const PUBLISH_WINDOW: Duration =
    Duration::from_secs(accountsapi::TOKEN_STATE_MAX_AGE.as_secs() + JWKS_CACHE_TTL.as_secs() + 30);

/// How old the active key's `created_at` (the rotation time) must be before the prune retires
/// every `retiring` key: the old key signs until the new one is [`PUBLISH_WINDOW`] old and a
/// signer may keep it cached for [`crate::jwt::ACTIVE_KEY_CACHE_TTL`] more, and its last token
/// verifies for [`accountsapi::ACCESS_TTL_MINUTES`] plus [`accountsapi::ACCESS_EXP_LEEWAY`].
pub(crate) const RETIRE_AFTER: Duration = Duration::from_secs(
    PUBLISH_WINDOW.as_secs()
        + crate::jwt::ACTIVE_KEY_CACHE_TTL.as_secs()
        + accountsapi::ACCESS_TTL_MINUTES * 60
        + accountsapi::ACCESS_EXP_LEEWAY.as_secs(),
);

/// The clock [`SigningKeys`] ages its cached JWKS by.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// `{schema}` here and in [`SIGNING_KEYS_ONE_ACTIVE_DDL`] stands for the schema
/// [`migrate_signing_keys`] runs on.
const SIGNING_KEYS_DDL: &str = "\
CREATE TABLE IF NOT EXISTS {schema}.signing_keys (
	kid        text PRIMARY KEY,
	alg        text NOT NULL CHECK (alg = 'ES256'),
	sealed_key bytea NOT NULL,
	nonce      bytea NOT NULL,
	public_jwk jsonb NOT NULL,
	status     text NOT NULL CHECK (status IN ('active', 'retiring', 'retired')),
	created_at timestamptz NOT NULL DEFAULT now()
);";

const SIGNING_KEYS_ONE_ACTIVE_DDL: &str = "CREATE UNIQUE INDEX signing_keys_one_active_idx \
     ON {schema}.signing_keys (status) WHERE status = 'active'";

/// Every column of `signing_keys` and its `information_schema` data type, by name.
const COLUMNS: [(&str, &str); 7] = [
    ("alg", "text"),
    ("created_at", "timestamp with time zone"),
    ("kid", "text"),
    ("nonce", "bytea"),
    ("public_jwk", "jsonb"),
    ("sealed_key", "bytea"),
    ("status", "text"),
];

/// The AES-256-GCM key-encryption key the signing keys are sealed under.
#[derive(Clone)]
pub(crate) struct SigningKek([u8; 32]);

impl std::fmt::Debug for SigningKek {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SigningKek(..)")
    }
}

impl SigningKek {
    /// Standard base64 of exactly 32 bytes, canonical padding, read from the env variable `env`,
    /// which its errors name; the error never holds the value.
    pub(crate) fn parse(env: &str, raw: &str) -> anyhow::Result<SigningKek> {
        if raw.trim().is_empty() {
            anyhow::bail!(
                "invalid {env}: blank; set standard base64 of 32 random bytes \
                 (openssl rand -base64 32)"
            );
        }
        let bytes = STANDARD.decode(raw).ok().and_then(|b| <[u8; 32]>::try_from(b).ok());
        match bytes {
            Some(key) => Ok(SigningKek(key)),
            None => anyhow::bail!(
                "invalid {env}: not standard base64 of exactly 32 bytes \
                 (openssl rand -base64 32)"
            ),
        }
    }

    fn aead(&self) -> LessSafeKey {
        let key = UnboundKey::new(&AES_256_GCM, &self.0).expect("AES-256 takes a 32-byte key");
        LessSafeKey::new(key)
    }
}

/// The KEK an env value names: unset is `None`; blank, malformed or non-UTF-8 is an error.
pub(crate) fn kek_from(raw: Option<OsString>) -> anyhow::Result<Option<SigningKek>> {
    kek_from_as(KEK_ENV, raw)
}

fn kek_from_as(env: &str, raw: Option<OsString>) -> anyhow::Result<Option<SigningKek>> {
    let Some(raw) = raw else { return Ok(None) };
    let raw = raw
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid {env}: not UTF-8"))?;
    SigningKek::parse(env, &raw).map(Some)
}

/// [`kek_from`] where an unset variable is an error too.
pub(crate) fn required_kek(raw: Option<OsString>) -> anyhow::Result<SigningKek> {
    required_kek_as(KEK_ENV, raw)
}

fn required_kek_as(env: &str, raw: Option<OsString>) -> anyhow::Result<SigningKek> {
    kek_from_as(env, raw)?.ok_or_else(|| {
        anyhow::anyhow!(
            "{env} is required: standard base64 of 32 random bytes (openssl rand -base64 32) \
             that seals accounts' OIDC signing keys"
        )
    })
}

/// The OIDC issuer an env value names: unset is [`accountsapi::DEFAULT_OIDC_ISSUER`]; any
/// other value must be a canonical absolute http(s) URL whose path is exactly `/accounts/oidc`.
pub(crate) fn oidc_issuer(raw: Option<OsString>) -> anyhow::Result<String> {
    let Some(raw) = raw else {
        return Ok(accountsapi::DEFAULT_OIDC_ISSUER.to_string());
    };
    let raw = raw
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid {ISSUER_ENV}: not UTF-8"))?;
    let valid = url::Url::parse(&raw).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.host().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.path() == "/accounts/oidc"
            && u.query().is_none()
            && u.fragment().is_none()
            && u.as_str() == raw
    });
    if !valid {
        anyhow::bail!(
            "invalid {ISSUER_ENV} {raw:?}: must be a canonical absolute http or https URL whose \
             path is exactly /accounts/oidc, with no query, fragment or trailing slash"
        );
    }
    Ok(raw)
}

/// A freshly generated key, sealed and ready to insert.
pub(crate) struct NewKey {
    pub(crate) kid: String,
    pub(crate) sealed_key: Vec<u8>,
    pub(crate) nonce: Vec<u8>,
    pub(crate) public_jwk: serde_json::Value,
}

impl NewKey {
    pub(crate) fn generate(kek: &SigningKek) -> anyhow::Result<NewKey> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| anyhow::anyhow!("accounts: generate an ES256 signing key"))?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .map_err(|e| anyhow::anyhow!("accounts: parse the generated signing key: {e}"))?;
        let (x, y) = point_coordinates(pair.public_key().as_ref())?;
        let kid = thumbprint(&x, &y);
        let public_jwk = serde_json::to_value(es256_jwk(x, y, kid.clone()))?;
        let (nonce, sealed_key) = seal(kek, &kid, pkcs8.as_ref())?;
        Ok(NewKey {
            kid,
            sealed_key,
            nonce,
            public_jwk,
        })
    }
}

fn es256_jwk(x: String, y: String, kid: String) -> PublicJwk {
    PublicJwk {
        kty: "EC".into(),
        crv: "P-256".into(),
        x,
        y,
        kid,
        use_: "sig".into(),
        alg: "ES256".into(),
    }
}

/// The JWKS document: every `active` and `retiring` key's [`PublicJwk`].
#[derive(Serialize)]
pub(crate) struct JwkSet {
    pub(crate) keys: Vec<PublicJwk>,
}

/// The live public keys of `{schema}.signing_keys`, read again at most once per
/// [`JWKS_CACHE_TTL`]; a read that fails past the window is an error, never the previous set.
pub(crate) struct SigningKeys {
    pool: sqlx::PgPool,
    schema: String,
    now: Clock,
    cached: tokio::sync::Mutex<Option<(Instant, Arc<JwkSet>)>>,
}

impl SigningKeys {
    pub(crate) fn with_clock(pool: sqlx::PgPool, schema: &str, now: Clock) -> SigningKeys {
        SigningKeys {
            pool,
            schema: schema.to_string(),
            now,
            cached: tokio::sync::Mutex::new(None),
        }
    }

    pub(crate) async fn jwks(&self) -> anyhow::Result<Arc<JwkSet>> {
        let mut cached = self.cached.lock().await;
        let now = (self.now)();
        if let Some((read_at, set)) = cached.as_ref() {
            if now.saturating_duration_since(*read_at) < JWKS_CACHE_TTL {
                return Ok(set.clone());
            }
        }
        let set = Arc::new(self.read().await?);
        *cached = Some((now, set.clone()));
        Ok(set)
    }

    async fn read(&self) -> anyhow::Result<JwkSet> {
        let rows: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT public_jwk::text FROM {}.signing_keys \
             WHERE status IN ('active', 'retiring') ORDER BY created_at, kid",
            self.schema
        )))
        .fetch_all(&self.pool)
        .await?;
        let keys = rows
            .iter()
            .map(|(jwk,)| serde_json::from_str(jwk))
            .collect::<Result<Vec<PublicJwk>, _>>()?;
        Ok(JwkSet { keys })
    }

    /// The newest [`KEYS_SHOWN`] keys of every status, newest first; no secret column is read.
    pub(crate) async fn listing(&self) -> Result<Vec<KeyRow>, sqlx::Error> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT kid, status, to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
             FROM {}.signing_keys ORDER BY created_at DESC, kid LIMIT $1",
            self.schema
        )))
        .bind(KEYS_SHOWN)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(kid, status, created)| KeyRow { kid, status, created })
            .collect())
    }
}

/// The most keys [`SigningKeys::listing`] returns.
pub(crate) const KEYS_SHOWN: i64 = 20;

/// One signing key as the admin lists it: its kid, status and UTC creation minute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyRow {
    pub(crate) kid: String,
    pub(crate) status: String,
    pub(crate) created: String,
}

/// The base64url `x` and `y` of an uncompressed SEC1 P-256 point.
fn point_coordinates(point: &[u8]) -> anyhow::Result<(String, String)> {
    match point {
        [0x04, xy @ ..] if xy.len() == 64 => Ok((URL_SAFE_NO_PAD.encode(&xy[..32]), URL_SAFE_NO_PAD.encode(&xy[32..]))),
        _ => anyhow::bail!("accounts: the signing key's public point is not uncompressed P-256"),
    }
}

/// RFC 7638 JWK thumbprint of a P-256 key: base64url SHA-256 of its required members in
/// lexicographic order, no whitespace.
pub(crate) fn thumbprint(x: &str, y: &str) -> String {
    let canonical = format!(r#"{{"crv":"P-256","kty":"EC","x":"{x}","y":"{y}"}}"#);
    URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes()))
}

/// Seals `plaintext` under a fresh random nonce with `kid` as the AAD: `(nonce, ciphertext)`.
pub(crate) fn seal(kek: &SigningKek, kid: &str, plaintext: &[u8]) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow::anyhow!("accounts: draw a signing key nonce"))?;
    let mut sealed = plaintext.to_vec();
    kek.aead()
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(kid.as_bytes()),
            &mut sealed,
        )
        .map_err(|_| anyhow::anyhow!("accounts: seal a signing key"))?;
    Ok((nonce.to_vec(), sealed))
}

/// Opens a sealed key; `None` when the KEK, the `kid`, the nonce or the ciphertext differ
/// from the ones it was sealed with.
pub(crate) fn open(kek: &SigningKek, kid: &str, nonce: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut buf = sealed.to_vec();
    let plain = kek
        .aead()
        .open_in_place(nonce, Aad::from(kid.as_bytes()), &mut buf)
        .ok()?;
    Some(plain.to_vec())
}

/// Creates `{schema}.signing_keys` and its one-active index after refusing a table of
/// another shape, then guarantees one active key and opens every live key under `kek`.
pub(crate) async fn migrate_signing_keys(pool: &sqlx::PgPool, schema: &str, kek: &SigningKek) -> anyhow::Result<()> {
    refuse_stale_signing_keys(pool, schema).await?;
    Ddl::new(pool)
        .sql(on_schema(SIGNING_KEYS_DDL, schema))
        .index(
            on_schema("{schema}.signing_keys_one_active_idx", schema),
            on_schema(SIGNING_KEYS_ONE_ACTIVE_DDL, schema),
        )
        .run()
        .await?;
    ensure_active_key(pool, schema, kek).await
}

/// `template` with `{schema}` replaced, leaked once per migrate because `Ddl` holds
/// `&'static str`.
fn on_schema(template: &str, schema: &str) -> &'static str {
    Box::leak(template.replace("{schema}", schema).into_boxed_str())
}

/// Refuses a `{schema}.signing_keys` whose columns differ from [`SIGNING_KEYS_DDL`]'s:
/// `CREATE TABLE IF NOT EXISTS` keeps the old table. Runs before the DDL, whose index
/// would otherwise fail on a table without `status`.
async fn refuse_stale_signing_keys(pool: &sqlx::PgPool, schema: &str) -> anyhow::Result<()> {
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text FROM information_schema.columns \
         WHERE table_schema = $1 AND table_name = 'signing_keys' ORDER BY column_name",
    )
    .bind(schema)
    .fetch_all(pool)
    .await?;
    let matches = columns.iter().map(|(n, t)| (n.as_str(), t.as_str())).eq(COLUMNS);
    if !columns.is_empty() && !matches {
        anyhow::bail!(
            "accounts: {schema}.signing_keys has another shape than this build creates. Remedy: \
             DROP TABLE {schema}.signing_keys; and reboot (invalidates issued tokens)."
        );
    }
    Ok(())
}

/// Why a rotation wrote nothing, beside a database failure; the admin action answers each with
/// its own error kind.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RotateRefusal {
    #[error("accounts: rotate before migrate resolved {}", KEK_ENV)]
    KekUnresolved,
    #[error("accounts: {schema}.signing_keys holds {active} active keys, not one")]
    NotOneActive { schema: String, active: usize },
}

/// The outcome of [`rotate_signing_key`]: the kid now `retiring` and the new `active` one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rotated {
    pub(crate) retiring_kid: String,
    pub(crate) active_kid: String,
}

/// In one transaction turns the `active` key into `retiring` and inserts a new ES256 key sealed
/// under `kek` as `active`. A table lock serializes it with other rotations and boot inserts,
/// so two concurrent rotations both succeed, one after the other. The new key's `created_at`
/// is read after the lock, so a later rotation's key is always the newer one. A table with no
/// active row is an error and writes nothing.
pub(crate) async fn rotate_signing_key(pool: &sqlx::PgPool, schema: &str, kek: &SigningKek) -> anyhow::Result<Rotated> {
    let key = NewKey::generate(kek)?;
    let mut tx = pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "LOCK TABLE {schema}.signing_keys IN SHARE ROW EXCLUSIVE MODE"
    )))
    .execute(&mut *tx)
    .await?;
    let retiring: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys SET status = 'retiring' WHERE status = 'active' RETURNING kid"
    )))
    .fetch_all(&mut *tx)
    .await?;
    let [(retiring_kid,)] = <[(String,); 1]>::try_from(retiring).map_err(|rows| RotateRefusal::NotOneActive {
        schema: schema.to_string(),
        active: rows.len(),
    })?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {schema}.signing_keys \
         (kid, alg, sealed_key, nonce, public_jwk, status, created_at) \
         VALUES ($1, 'ES256', $2, $3, $4::jsonb, 'active', clock_timestamp())"
    )))
    .bind(&key.kid)
    .bind(&key.sealed_key)
    .bind(&key.nonce)
    .bind(key.public_jwk.to_string())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Rotated {
        retiring_kid,
        active_kid: key.kid,
    })
}

/// What [`reseal_signing_keys`] did: `kids` it re-sealed from the old KEK to the new one and
/// `already` it found sealed under the new KEK and left as they were, each in byte order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resealed {
    pub kids: Vec<String>,
    pub already: Vec<String>,
}

/// Re-seals every row of `accounts.signing_keys`, whatever its status, from the KEK in `old`
/// (the value of [`KEK_ENV`]) to the KEK in `new` (the value of [`NEW_KEK_ENV`]) in one
/// transaction. The same KEK in both is refused with nothing written. A row already sealed
/// under the new KEK is left as it is, so a re-run after a partial or mixed table finishes it;
/// a row that opens under neither KEK fails the whole run, naming the kid, with no row
/// written. Run it with accounts stopped, then restart accounts with the new KEK.
pub async fn reseal_signing_keys(
    pool: &sqlx::PgPool,
    old: Option<OsString>,
    new: Option<OsString>,
) -> anyhow::Result<Resealed> {
    let old = required_kek(old)?;
    let new = required_kek_as(NEW_KEK_ENV, new)?;
    reseal_in(pool, crate::SIGNING_KEYS_SCHEMA, &old, &new).await
}

/// [`reseal_signing_keys`] on `{schema}.signing_keys`. The table lock is the one rotation
/// takes, so a rotation or boot insert cannot add a row under the old KEK behind the read.
/// Each row is opened under the old KEK first and, only when that fails, under the new one.
pub(crate) async fn reseal_in(
    pool: &sqlx::PgPool,
    schema: &str,
    old: &SigningKek,
    new: &SigningKek,
) -> anyhow::Result<Resealed> {
    if old.0 == new.0 {
        anyhow::bail!(
            "accounts: {KEK_ENV} and {NEW_KEK_ENV} hold the same KEK; set {NEW_KEK_ENV} to a new \
             one (openssl rand -base64 32); no key was re-sealed"
        );
    }
    let mut tx = pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "LOCK TABLE {schema}.signing_keys IN SHARE ROW EXCLUSIVE MODE"
    )))
    .execute(&mut *tx)
    .await?;
    let rows: Vec<(String, Vec<u8>, Vec<u8>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT kid, sealed_key, nonce FROM {schema}.signing_keys ORDER BY kid COLLATE \"C\""
    )))
    .fetch_all(&mut *tx)
    .await?;
    let mut resealed = Vec::with_capacity(rows.len());
    let mut already = Vec::new();
    for (kid, sealed, nonce) in rows {
        let Some(plain) = open(old, &kid, &nonce, &sealed) else {
            if open(new, &kid, &nonce, &sealed).is_some() {
                already.push(kid);
                continue;
            }
            anyhow::bail!(
                "accounts: signing key {kid} in {schema}.signing_keys opens under neither \
                 {KEK_ENV} nor {NEW_KEK_ENV}; no key was re-sealed"
            );
        };
        let (nonce, sealed) = seal(new, &kid, &plain)?;
        resealed.push((kid, nonce, sealed));
    }
    for (kid, nonce, sealed) in &resealed {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {schema}.signing_keys SET sealed_key = $2, nonce = $3 WHERE kid = $1"
        )))
        .bind(kid)
        .bind(sealed)
        .bind(nonce)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Resealed {
        kids: resealed.into_iter().map(|(kid, _, _)| kid).collect(),
        already,
    })
}

/// Turns every `retiring` key older than the active key `retired` once the active key's
/// `created_at` is older than [`RETIRE_AFTER`]; the number of keys retired.
pub(crate) async fn retire_signing_keys(conn: &mut sqlx::PgConnection, schema: &str) -> sqlx::Result<u64> {
    let retired = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys r SET status = 'retired' WHERE r.status = 'retiring' \
         AND EXISTS (SELECT 1 FROM {schema}.signing_keys a WHERE a.status = 'active' \
         AND a.created_at < now() - make_interval(secs => $1) \
         AND r.created_at < a.created_at)"
    )))
    .bind(RETIRE_AFTER.as_secs_f64())
    .execute(conn)
    .await?;
    Ok(retired.rows_affected())
}

/// Inserts a new active ES256 key; does nothing when another boot's active row already holds
/// the one-active index.
async fn insert_active_key(pool: &sqlx::PgPool, schema: &str, kek: &SigningKek) -> anyhow::Result<()> {
    let key = NewKey::generate(kek)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {schema}.signing_keys (kid, alg, sealed_key, nonce, public_jwk, status) \
         VALUES ($1, 'ES256', $2, $3, $4::jsonb, 'active') ON CONFLICT DO NOTHING"
    )))
    .bind(&key.kid)
    .bind(&key.sealed_key)
    .bind(&key.nonce)
    .bind(key.public_jwk.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

/// Opens every `active` and `retiring` row of `{schema}.signing_keys` under `kek`, failing
/// with the remedy on the first that does not open; the number of `active` rows.
async fn open_live_keys(pool: &sqlx::PgPool, schema: &str, kek: &SigningKek) -> anyhow::Result<usize> {
    let rows: Vec<(String, Vec<u8>, Vec<u8>, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT kid, sealed_key, nonce, status FROM {schema}.signing_keys \
         WHERE status IN ('active', 'retiring')"
    )))
    .fetch_all(pool)
    .await?;
    let rng = SystemRandom::new();
    for (kid, sealed, nonce, _) in &rows {
        let opened = open(kek, kid, nonce, sealed)
            .filter(|der| EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der, &rng).is_ok());
        if opened.is_none() {
            anyhow::bail!(
                "accounts: signing key {kid} in {schema}.signing_keys does not open under \
                 {KEK_ENV}. Remedy: restore the previous {KEK_ENV}, or DROP TABLE \
                 {schema}.signing_keys (invalidates issued tokens)."
            );
        }
    }
    Ok(rows.iter().filter(|r| r.3 == "active").count())
}

/// Inserts an ES256 key only when every live row opens under `kek` and none is active, then
/// re-reads and opens again: a boot whose insert lost the race opens the winner's key.
async fn ensure_active_key(pool: &sqlx::PgPool, schema: &str, kek: &SigningKek) -> anyhow::Result<()> {
    let mut active = open_live_keys(pool, schema, kek).await?;
    if active == 0 {
        insert_active_key(pool, schema, kek).await?;
        active = open_live_keys(pool, schema, kek).await?;
    }
    if active != 1 {
        anyhow::bail!("accounts: {schema}.signing_keys holds {active} active keys after boot ensured one");
    }
    Ok(())
}
