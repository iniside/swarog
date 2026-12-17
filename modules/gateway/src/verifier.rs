//! The bearer-token → user_id verifier the gateway consults at its single
//! auth-once seam. A consumer-defined interface (CLAUDE.md rule 4): the gateway
//! depends on the *capability* to verify a token, not on the `accounts` module.
//!
//! The real verifier is [`JwtVerifier`]: it checks an ES256 access token locally
//! against a snapshot of the `accounts.token_state` capability
//! (`accountsapi::TokenState`, a CONTRACT crate), which a pull loop refreshes. The
//! registry swap keeps it topology-blind: the accounts module provides the capability
//! locally, and an `accountsrpc` edge client provides it in every other split process.
//!
//! Fallback policy (NO silent dev fallback): when the capability is absent at init
//! the gateway FAILS STARTUP loudly — unless `GATEWAY_DEV_VERIFIER` is EXPLICITLY set
//! truthy, which enables [`DevSessionVerifier`] with its loud warning. A
//! mis-configured split gateway can no longer silently accept `dev-` tokens.
//!
//! [`JwtVerifier`] caches each token that passed the full check, so a repeat skips only
//! the ES256 signature, `iss`, `aud` and header checks; `exp` and every revocation are
//! checked against the current snapshot on every request, hit or miss.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Once, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use lifecycle::Context;
use serde::Deserialize;

/// The single non-auth failure class of a [`SessionVerifier::verify`]: the verifier
/// has no current answer from accounts and so cannot say whether the token is valid. It is DISTINCT from `Ok(None)` (the token is definitively
/// missing/invalid): an outage must surface as 503/`Status::Unavailable` (retry may
/// succeed), never masquerade as an invalid session (which would log users out en
/// masse the moment accounts blips).
#[derive(Debug)]
pub struct VerifyUnavailable;

/// Verifies a bearer token and returns the caller's `user_id`, `Ok(None)` when the
/// token is missing/invalid, or `Err(VerifyUnavailable)` when the verifier itself is
/// unreachable (an accounts outage — a retryable dependency failure, NOT an invalid
/// session). The gateway calls this at exactly one place — the front handler, after
/// extracting the `Authorization: Bearer <token>` header — and threads the resolved id
/// through the operation as an `opsapi::Identity`. Nothing downstream re-verifies.
#[async_trait]
pub trait SessionVerifier: Send + Sync {
    async fn verify(&self, token: &str) -> Result<Option<String>, VerifyUnavailable>;
}

/// The `dev-` token prefix [`DevSessionVerifier`] accepts.
const DEV_PREFIX: &str = "dev-";

/// A dev-only [`SessionVerifier`] standing in for the real `accounts` token
/// verification. It accepts a token shaped **`dev-<user_id>`** and returns the
/// suffix verbatim as the user_id (e.g. `dev-alice` → `alice`,
/// `dev-4f9c…-uuid` → `4f9c…-uuid`); ANY other token is rejected. It emits a single
/// loud warning the first time it is consulted, so it is impossible to run this in
/// production without noticing dev auth is on.
pub struct DevSessionVerifier {
    warned: Once,
}

impl DevSessionVerifier {
    pub fn new() -> Self {
        DevSessionVerifier { warned: Once::new() }
    }
}

impl Default for DevSessionVerifier {
    fn default() -> Self {
        DevSessionVerifier::new()
    }
}

#[async_trait]
impl SessionVerifier for DevSessionVerifier {
    async fn verify(&self, token: &str) -> Result<Option<String>, VerifyUnavailable> {
        if token.len() > accountsapi::MAX_ACCESS_TOKEN_BYTES {
            return Ok(None);
        }
        self.warned.call_once(|| {
            tracing::warn!(
                "DEV SESSION AUTH IS ON: the gateway accepts any `Bearer dev-<user_id>` token \
                 as a verified user. This is a dev stand-in for `accounts` — NEVER run \
                 it in production."
            );
        });
        // `dev-` prefix with a non-empty suffix → that suffix is the user_id. The
        // dev verifier never has an outage — it is a pure prefix match.
        Ok(match token.strip_prefix(DEV_PREFIX) {
            Some(pid) if !pid.is_empty() => Some(pid.to_string()),
            _ => None,
        })
    }
}

/// How often the pull loop asks `accounts.token_state` for a fresh snapshot: the contract's
/// constant, which the split proof bounds revocation latency by.
pub(crate) const PULL_INTERVAL: Duration = accountsapi::TOKEN_STATE_PULL_INTERVAL;
/// The bound on one `token_state` call.
pub(crate) const PULL_TIMEOUT: Duration = Duration::from_secs(4);
/// The oldest snapshot [`JwtVerifier`] verifies with, measured from the instant its pull
/// started; past it every bearer answers [`VerifyUnavailable`]. The contract's constant, which
/// accounts' signing-key publish window is built on.
pub(crate) const SNAPSHOT_MAX_AGE: Duration = accountsapi::TOKEN_STATE_MAX_AGE;

/// The clocks [`JwtVerifier`] reads: wall time for a token's `iat` and `exp`, and a
/// monotonic instant for the age of its snapshot.
pub(crate) trait Clocks: Send + Sync {
    /// Wall time in Unix seconds.
    fn unix_now(&self) -> i64;
    fn mono_now(&self) -> Instant;
}

struct SystemClocks;

impl Clocks for SystemClocks {
    fn unix_now(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    fn mono_now(&self) -> Instant {
        Instant::now()
    }
}

/// The most verified tokens [`JwtVerifier`] caches: about 128 MiB at the 4096-byte token cap,
/// about 25 MB at today's token size. An insert at the cap is skipped, with no sweep and no
/// eviction of live entries, so a full cache costs no O(n) work on the request path; the sweep
/// each pull runs frees the expired entries and inserts resume.
pub(crate) const VERIFIED_CACHE_CAP: usize = 32_768;

/// The claims of an access token this verifier reads; `iss` and `aud` are checked by
/// the [`Validation`].
#[derive(Clone, Deserialize)]
struct AccessClaims {
    sub: String,
    sid: String,
    client_id: String,
    iat: i64,
    exp: i64,
}

/// A [`accountsapi::TokenStateSnapshot`] prepared for verification, stamped with the
/// instant before the pull that fetched it.
struct Loaded {
    pulled_at: Instant,
    validation: Validation,
    keys: HashMap<String, Arc<VerifyKey>>,
    revoked_families: HashSet<String>,
    revoked_users: HashMap<String, i64>,
    revoked_clients: HashMap<String, i64>,
}

/// What a signature check under one `kid` depends on: the snapshot's issuer and the key
/// material. [`Loaded::new`] reuses the previous snapshot's `Arc` only when all of them and
/// the `kid` are equal, so a cached entry holding this `Arc` is still valid exactly while
/// `Arc::ptr_eq` holds against the current snapshot's key for that `kid`.
struct VerifyKey {
    issuer: String,
    x: String,
    y: String,
    decoding: DecodingKey,
}

impl Loaded {
    fn new(snapshot: accountsapi::TokenStateSnapshot, pulled_at: Instant, previous: Option<&Loaded>) -> Loaded {
        let mut validation = Validation::new(Algorithm::ES256);
        validation.set_issuer(&[snapshot.issuer.as_str()]);
        validation.set_audience(&[accountsapi::SWAROG_AUDIENCE]);
        // `exp` is checked against the injected wall clock; with both `validate_exp` and
        // `validate_nbf` off jsonwebtoken reads no clock (jsonwebtoken-9.3.1 validation.rs:271).
        validation.validate_exp = false;
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let mut keys = HashMap::new();
        for jwk in snapshot.keys {
            if jwk.kty != "EC" || jwk.crv != "P-256" || jwk.alg != "ES256" {
                continue;
            }
            let same = previous
                .and_then(|p| p.keys.get(&jwk.kid))
                .filter(|k| k.issuer == snapshot.issuer && k.x == jwk.x && k.y == jwk.y);
            if let Some(same) = same {
                keys.insert(jwk.kid, same.clone());
                continue;
            }
            match DecodingKey::from_ec_components(&jwk.x, &jwk.y) {
                Ok(decoding) => {
                    let key = VerifyKey {
                        issuer: snapshot.issuer.clone(),
                        x: jwk.x,
                        y: jwk.y,
                        decoding,
                    };
                    keys.insert(jwk.kid, Arc::new(key));
                }
                Err(err) => {
                    tracing::warn!(%err, kid = %jwk.kid, "gateway: skipping an unreadable signing key");
                }
            }
        }
        Loaded {
            pulled_at,
            validation,
            keys,
            revoked_families: snapshot.revoked_families.into_iter().collect(),
            revoked_users: cut_offs(snapshot.revoked_users),
            revoked_clients: cut_offs(snapshot.revoked_clients),
        }
    }

    /// The claims, `kid` and key of an ES256 `at+jwt` that passes the header, signature,
    /// `iss` and `aud` checks; `None` otherwise. [`Loaded::admits`] decides the rest.
    fn signature(&self, token: &str) -> Option<(AccessClaims, String, Arc<VerifyKey>)> {
        let header = jsonwebtoken::decode_header(token).ok()?;
        if header.alg != Algorithm::ES256 || header.typ.as_deref() != Some(accountsapi::ACCESS_TOKEN_TYP) {
            return None;
        }
        let kid = header.kid?;
        let key = self.keys.get(&kid)?.clone();
        let claims = jsonwebtoken::decode::<AccessClaims>(token, &key.decoding, &self.validation)
            .ok()?
            .claims;
        Some((claims, kid, key))
    }

    /// The checks every request runs, a cache hit included: `exp` with the leeway, a non-empty
    /// `sub`, and no family, user or client revocation in this snapshot refusing the token.
    fn admits(&self, claims: &AccessClaims, unix_now: i64) -> bool {
        if expired(claims.exp, unix_now) || claims.sub.is_empty() {
            return false;
        }
        if self.revoked_families.contains(&claims.sid) {
            return false;
        }
        let refused = |cut_offs: &HashMap<String, i64>, id: &str| {
            cut_offs.get(id).is_some_and(|revoked_at| claims.iat <= *revoked_at)
        };
        !(refused(&self.revoked_users, &claims.sub) || refused(&self.revoked_clients, &claims.client_id))
    }
}

/// Whether `exp` is past `unix_now` by more than [`accountsapi::ACCESS_EXP_LEEWAY`].
fn expired(exp: i64, unix_now: i64) -> bool {
    let leeway = i64::try_from(accountsapi::ACCESS_EXP_LEEWAY.as_secs()).unwrap_or(i64::MAX);
    exp < unix_now.saturating_sub(leeway)
}

/// A token that passed the full check: its claims and the key that verified it.
struct Cached {
    claims: AccessClaims,
    kid: String,
    key: Arc<VerifyKey>,
}

/// The verified tokens, keyed by the whole token string, at most `cap` of them.
struct VerifiedCache {
    cap: usize,
    entries: HashMap<String, Cached>,
}

/// Cut-offs by id; a repeated id keeps its latest cut-off.
fn cut_offs(revoked: Vec<accountsapi::Revoked>) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    for r in revoked {
        let at = map.entry(r.id).or_insert(r.revoked_at_unix);
        *at = (*at).max(r.revoked_at_unix);
    }
    map
}

/// The real verifier: checks an ES256 access token locally against the latest
/// `accounts.token_state` snapshot. A bearer over [`accountsapi::MAX_ACCESS_TOKEN_BYTES`]
/// is `Ok(None)` before anything else; no snapshot, or one older than
/// [`SNAPSHOT_MAX_AGE`], is `Err(VerifyUnavailable)`. Verified tokens are cached across
/// snapshot swaps (see [`VERIFIED_CACHE_CAP`]).
pub struct JwtVerifier {
    source: Arc<dyn accountsapi::TokenState>,
    clocks: Arc<dyn Clocks>,
    state: RwLock<Option<Arc<Loaded>>>,
    cache: Mutex<VerifiedCache>,
    #[cfg(test)]
    signature_checks: std::sync::atomic::AtomicUsize,
}

impl JwtVerifier {
    pub fn new(source: Arc<dyn accountsapi::TokenState>) -> JwtVerifier {
        JwtVerifier::with_clocks(source, Arc::new(SystemClocks), VERIFIED_CACHE_CAP)
    }

    pub(crate) fn with_clocks(
        source: Arc<dyn accountsapi::TokenState>,
        clocks: Arc<dyn Clocks>,
        cache_cap: usize,
    ) -> JwtVerifier {
        JwtVerifier {
            source,
            clocks,
            state: RwLock::new(None),
            cache: Mutex::new(VerifiedCache {
                cap: cache_cap,
                entries: HashMap::new(),
            }),
            #[cfg(test)]
            signature_checks: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// How many full signature checks `verify` has run.
    #[cfg(test)]
    pub(crate) fn signature_checks(&self) -> usize {
        self.signature_checks.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// How many verified tokens are cached.
    #[cfg(test)]
    pub(crate) fn cached_len(&self) -> usize {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).entries.len()
    }

    /// One pull: on success the snapshot replaces the previous one whole, stamped with
    /// the instant taken before the call; on failure the previous snapshot stays. Either way
    /// the cached tokens past `exp` and the leeway are swept out.
    pub(crate) async fn refresh_once(&self) {
        let started = self.clocks.mono_now();
        match tokio::time::timeout(PULL_TIMEOUT, self.source.token_state()).await {
            Ok(Ok(snapshot)) => {
                let previous = self.state.read().unwrap_or_else(|e| e.into_inner()).clone();
                let loaded = Arc::new(Loaded::new(snapshot, started, previous.as_deref()));
                *self.state.write().unwrap_or_else(|e| e.into_inner()) = Some(loaded);
            }
            Ok(Err(err)) => {
                tracing::warn!(%err, "gateway: token_state pull failed (accounts unreachable?)");
            }
            Err(_) => {
                tracing::warn!(
                    timeout_ms = PULL_TIMEOUT.as_millis(),
                    "gateway: token_state pull timed out"
                );
            }
        }
        let unix_now = self.clocks.unix_now();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.entries.retain(|_, cached| !expired(cached.claims.exp, unix_now));
    }

    /// Spawns the pull loop: one pull at once, then one every [`PULL_INTERVAL`].
    pub(crate) fn spawn_pull(self: &Arc<Self>) -> PullTask {
        let verifier = self.clone();
        let task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(PULL_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                verifier.refresh_once().await;
            }
        });
        PullTask { task }
    }

    /// Whether a snapshot younger than [`SNAPSHOT_MAX_AGE`] is loaded: exactly when `verify`
    /// is not `Err(VerifyUnavailable)`.
    pub(crate) fn is_fresh(&self) -> bool {
        self.fresh().is_some()
    }

    /// The `/readyz` check `"token-state"`: red while there is no fresh snapshot, so a dead
    /// or failing pull loop is visible there and not only as 503s on requests.
    pub(crate) fn readiness_check(self: &Arc<Self>) -> httpmw::ReadyCheck {
        let verifier = self.clone();
        httpmw::ReadyCheck::new("token-state", move || {
            let verifier = verifier.clone();
            async move {
                if verifier.is_fresh() {
                    Ok(())
                } else {
                    Err(format!(
                        "no accounts.token_state snapshot pulled in the last {}s",
                        SNAPSHOT_MAX_AGE.as_secs()
                    ))
                }
            }
        })
    }

    fn fresh(&self) -> Option<Arc<Loaded>> {
        let loaded = self.state.read().unwrap_or_else(|e| e.into_inner()).clone()?;
        let age = self.clocks.mono_now().saturating_duration_since(loaded.pulled_at);
        (age <= SNAPSHOT_MAX_AGE).then_some(loaded)
    }

    /// The cached claims of `token` while `loaded` still holds the very key that verified
    /// it and it is not past `exp`; a stale entry is removed and `None` returned.
    fn cached(&self, token: &str, loaded: &Loaded, unix_now: i64) -> Option<AccessClaims> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let cached = cache.entries.get(token)?;
        let same_key = loaded
            .keys
            .get(&cached.kid)
            .is_some_and(|k| Arc::ptr_eq(k, &cached.key));
        if same_key && !expired(cached.claims.exp, unix_now) {
            return Some(cached.claims.clone());
        }
        cache.entries.remove(token);
        None
    }

    /// Caches a token that passed the full check; skipped when the cache is at its cap.
    fn insert(&self, token: &str, cached: Cached) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.entries.len() >= cache.cap && !cache.entries.contains_key(token) {
            return;
        }
        cache.entries.insert(token.to_owned(), cached);
    }
}

#[async_trait]
impl SessionVerifier for JwtVerifier {
    async fn verify(&self, token: &str) -> Result<Option<String>, VerifyUnavailable> {
        if token.len() > accountsapi::MAX_ACCESS_TOKEN_BYTES {
            return Ok(None);
        }
        let loaded = self.fresh().ok_or(VerifyUnavailable)?;
        let unix_now = self.clocks.unix_now();
        if let Some(claims) = self.cached(token, &loaded, unix_now) {
            return Ok(loaded.admits(&claims, unix_now).then_some(claims.sub));
        }
        #[cfg(test)]
        self.signature_checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let Some((claims, kid, key)) = loaded.signature(token) else {
            return Ok(None);
        };
        if !loaded.admits(&claims, unix_now) {
            return Ok(None);
        }
        let sub = claims.sub.clone();
        self.insert(token, Cached { claims, kid, key });
        Ok(Some(sub))
    }
}

/// The running pull loop of a [`JwtVerifier`], owned by the gateway from `start` to
/// `stop`.
pub(crate) struct PullTask {
    task: tokio::task::JoinHandle<()>,
}

impl PullTask {
    /// Aborts the loop and awaits the aborted handle; a pull in flight is a retry-safe
    /// read, so nothing needs a graceful end and the stop takes no grace.
    pub(crate) async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// What [`resolve_verifier`] chose: the verifier the front door uses and, when it is a
/// [`JwtVerifier`], that verifier again so the gateway runs its pull loop.
pub(crate) struct ResolvedVerifier {
    pub(crate) verifier: Arc<dyn SessionVerifier>,
    pub(crate) pull: Option<Arc<JwtVerifier>>,
}

/// Resolves the process's [`SessionVerifier`] at gateway `init` (phase 2 — every
/// provider's phase-1 `register`, module or stub, has already run):
///
///   1. the `accounts.token_state` capability, when present → [`JwtVerifier`];
///   2. else, `GATEWAY_DEV_VERIFIER` EXPLICITLY truthy (`1`/`true`/`on`) →
///      [`DevSessionVerifier`] with a loud warning;
///   3. else → **fail startup loudly** (review item 5: no silent dev fallback).
pub(crate) fn resolve_verifier(ctx: &Context) -> anyhow::Result<ResolvedVerifier> {
    resolve_verifier_with(ctx, dev_verifier_on(|key| std::env::var(key).ok()))
}

pub(crate) fn resolve_verifier_with(ctx: &Context, dev_verifier: bool) -> anyhow::Result<ResolvedVerifier> {
    if let Some(source) = ctx
        .registry()
        .try_require::<dyn accountsapi::TokenState>(accountsapi::token_state_rpc::REGISTRY_KEY)
    {
        let jwt = Arc::new(JwtVerifier::new(source));
        return Ok(ResolvedVerifier {
            verifier: jwt.clone(),
            pull: Some(jwt),
        });
    }
    if dev_verifier {
        tracing::warn!(
            "gateway: no accounts.token_state capability in this process; GATEWAY_DEV_VERIFIER \
             is explicitly set, so falling back to DevSessionVerifier (dev-<user_id> tokens)"
        );
        return Ok(ResolvedVerifier {
            verifier: Arc::new(DevSessionVerifier::new()),
            pull: None,
        });
    }
    anyhow::bail!(
        "gateway: no accounts.token_state capability is available in this process — add the \
         accounts module (monolith) or a remote::Stub::new(\"accounts\", ..., \
         accountsrpc::remote_factories()) (split), or set GATEWAY_DEV_VERIFIER=1 explicitly \
         for local dev-token auth"
    )
}

/// `true` only when `GATEWAY_DEV_VERIFIER` is EXPLICITLY set truthy (`1`/`true`/`on`,
/// case-insensitive) in `var`, the environment reader; unset is `false`.
pub(crate) fn dev_verifier_on(var: impl Fn(&str) -> Option<String>) -> bool {
    matches!(
        var("GATEWAY_DEV_VERIFIER"),
        Some(v) if v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on")
    )
}
