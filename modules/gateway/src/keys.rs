//! The API-key → client-class policy verifier the gateway consults on every
//! op-dispatched request — the SECOND credential seam beside `verifier.rs`'s session
//! verifier, and deliberately the same shape: a consumer-defined trait (rule 4), a
//! REAL adapter over the `apikeys.keys` capability (`apikeysapi::Keys`, a CONTRACT
//! crate — never the impl), resolved from the registry at gateway `init`, and an
//! explicit-only dev escape hatch. A session bearer authorizes the *user*; a key
//! authorizes the *client class* — orthogonal checks, both enforced at the front.
//!
//! Unlike sessions, key lookups sit on EVERY request (both planes), so the real
//! verifier wraps the capability in a small TTL cache (5 s): `Ok(Some)` AND `Ok(None)`
//! are cached (bounding DB/edge chatter under bad-key spam), but an `Err` is NEVER
//! cached — an apikeys-svc blip must not poison a valid key as a 401 for a whole TTL.
//! An `Err` (store blip, load-shed) surfaces as [`LookupUnavailable`] →
//! 503/`Status::Unavailable` (logged `error!`), never as "invalid api key" — exactly
//! `verifier.rs`'s `VerifyUnavailable` posture. Revocation and policy edits therefore
//! propagate within ≤ TTL in both topologies.
//!
//! Fallback policy (NO silent dev fallback, mirroring `resolve_verifier`): when the
//! capability is absent at init the gateway FAILS STARTUP loudly — unless
//! `APIKEYS_DEV_ALLOW` is EXPLICITLY set truthy, which enables [`AllowAllKeyVerifier`]
//! with its loud warning.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Once, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lifecycle::Context;
use opsapi::Status;

use apikeysapi::KeyRecord;

/// How long one key lookup result (present OR absent) is served from the cache before
/// the capability is consulted again — the propagation bound for a revoke/policy edit.
const KEY_CACHE_TTL: Duration = Duration::from_secs(5);

/// Cache size bound: on insert, expired entries are purged first (`retain`); if the
/// map is still at this many entries the single oldest surviving entry is evicted
/// (`min_by_key` over insertion time/sequence, O(n)) — an attacker spraying distinct
/// garbage keys cannot grow memory without bound.
const KEY_CACHE_MAX_ENTRIES: usize = 10_000;
const KEY_LOOKUP_MAX_IN_FLIGHT: usize = 64;

struct CacheEntry {
    record: Option<KeyRecord>,
    inserted_at: Instant,
    sequence: u64,
}

struct CacheState {
    entries: HashMap<String, CacheEntry>,
    sequence: u64,
}
struct FlightState {
    locks: HashMap<String, (Weak<tokio::sync::Mutex<()>>, u64)>,
    sequence: u64,
    misses: u64,
}

/// The single non-key-validity failure class of a [`KeyVerifier::lookup`]: the
/// verifier could not consult the apikeys store (peer/store failure) or deliberately
/// shed the lookup under load. It is DISTINCT from `Ok(None)` (the key is definitively
/// unknown/revoked): an outage or shed must surface as 503/`Status::Unavailable`
/// (retry may succeed), never masquerade as an invalid key — mirroring
/// `verifier.rs::VerifyUnavailable`.
#[derive(Debug)]
pub struct LookupUnavailable;

/// Resolves an API key string to its [`KeyRecord`]: `Ok(None)` when the key is
/// definitively unknown from the store or revoked, `Err(LookupUnavailable)` when the
/// verifier itself cannot answer (store blip, load-shed) — exactly like
/// `SessionVerifier`'s three-state contract. The gateway calls this at exactly one
/// place per plane, after route/method match and before session auth.
#[async_trait]
pub trait KeyVerifier: Send + Sync {
    async fn lookup(&self, key: &str) -> Result<Option<KeyRecord>, LookupUnavailable>;
}

/// The four ways the front denies a request at the key check. One evaluation
/// ([`check_api_key`]) serves BOTH planes; only the response envelope differs, so the
/// message + status mapping lives here and cannot drift between HTTP and the client plane.
pub(crate) enum KeyDenial {
    /// No key was presented at all (no `X-Api-Key` header / no `api_key` field).
    Missing,
    /// A key was presented but is definitively unknown or revoked.
    Invalid,
    /// The key is valid but its policy does not include the requested method.
    Forbidden,
    /// The verifier could not answer (store blip, load-shed) — retryable, NOT a
    /// credential verdict.
    Unavailable,
}

impl KeyDenial {
    /// The plane-independent denial message (Decision 5's exact strings).
    pub(crate) fn message(&self) -> &'static str {
        match self {
            KeyDenial::Missing => "missing api key",
            KeyDenial::Invalid => "invalid api key",
            KeyDenial::Forbidden => "api key policy forbids this operation",
            KeyDenial::Unavailable => "api key verification unavailable",
        }
    }

    /// The domain [`Status`] (→ HTTP code via `Status::http`): a missing/unknown key
    /// is Unauthorized (401 — no acceptable credential), a policy miss is Forbidden
    /// (403 — credential understood, operation refused), a verifier outage/shed is
    /// Unavailable (503 — no verdict was reached, retry may succeed).
    pub(crate) fn status(&self) -> Status {
        match self {
            KeyDenial::Missing | KeyDenial::Invalid => Status::Unauthorized,
            KeyDenial::Forbidden => Status::Forbidden,
            KeyDenial::Unavailable => Status::Unavailable,
        }
    }
}

/// What the key check must prove about a presented key, beside its validity.
///
/// The MODE of the one key authority, not a second path: both variants share the
/// missing/invalid/unavailable verdicts and their [`KeyDenial`] mapping, so a fixed route
/// and an operation cannot classify the same key differently.
#[derive(Clone, Copy)]
pub(crate) enum KeyCheck<'a> {
    /// The key's policy must allow this wire method (every op-dispatched request).
    Policy(&'a str),
    /// Presence and validity only. A fixed route (`GET /push`) has no wire method to
    /// match a policy against, so nothing is added to any key's policy for it.
    PresenceOnly,
}

/// The key check both planes run after their route/method match: missing →
/// [`KeyDenial::Missing`], unknown/revoked → [`KeyDenial::Invalid`], policy miss (under
/// [`KeyCheck::Policy`]) → [`KeyDenial::Forbidden`], verifier outage/shed →
/// [`KeyDenial::Unavailable`], else `Ok(())` and the request proceeds to session auth.
pub(crate) async fn check_api_key(
    verifier: &dyn KeyVerifier,
    key: Option<&str>,
    check: KeyCheck<'_>,
) -> Result<(), KeyDenial> {
    let Some(key) = key else {
        return Err(KeyDenial::Missing);
    };
    let record = match verifier.lookup(key).await {
        Ok(Some(record)) => record,
        Ok(None) => return Err(KeyDenial::Invalid),
        Err(LookupUnavailable) => return Err(KeyDenial::Unavailable),
    };
    if let KeyCheck::Policy(method) = check {
        if !policy_allows(&record.policy, method) {
            return Err(KeyDenial::Forbidden);
        }
    }
    Ok(())
}

/// Evaluates a key policy against a wire method (Decision 4): the literal string
/// `full` allows everything; otherwise the policy is a comma-separated list of wire
/// method names, each compared exactly after trimming surrounding whitespace. An
/// empty policy allows nothing — and a NEW op is denied by every restricted key by
/// construction (absent from the list), which is the safe default.
pub(crate) fn policy_allows(policy: &str, method: &str) -> bool {
    policy == "full" || policy.split(',').any(|m| m.trim() == method)
}

/// A dev-only allow-all [`KeyVerifier`] for a process wired without the `apikeys`
/// capability (`APIKEYS_DEV_ALLOW` explicitly truthy). It resolves ANY presented key
/// string to a `full`-policy record ([`check_api_key`] still demands that *a* key be
/// presented — the missing-key 401 applies even in dev). It warns loudly exactly
/// once, so it is impossible to run in production without noticing.
pub struct AllowAllKeyVerifier {
    warned: Once,
}

impl AllowAllKeyVerifier {
    pub fn new() -> Self {
        AllowAllKeyVerifier { warned: Once::new() }
    }
}

impl Default for AllowAllKeyVerifier {
    fn default() -> Self {
        AllowAllKeyVerifier::new()
    }
}

#[async_trait]
impl KeyVerifier for AllowAllKeyVerifier {
    async fn lookup(&self, _key: &str) -> Result<Option<KeyRecord>, LookupUnavailable> {
        self.warned.call_once(|| {
            tracing::warn!(
                "DEV API-KEY ALLOW-ALL IS ON: the gateway resolves ANY presented API key to a \
                 `full` policy. This is a dev stand-in for `apikeys` — NEVER run it in \
                 production."
            );
        });
        Ok(Some(KeyRecord {
            name: "dev-allow-all".to_string(),
            policy: "full".to_string(),
        }))
    }
}

/// The REAL verifier: adapts the `apikeys.keys` capability to [`KeyVerifier`] behind
/// the TTL cache described in the module doc. `Ok(Some)`/`Ok(None)` are cached for
/// [`KEY_CACHE_TTL`]; an `Err` (apikeys store/peer failure) and a load-shed (flight
/// table saturated, global in-flight semaphore exhausted) are logged and surface as
/// [`LookupUnavailable`] for THIS request only — never cached, so one blip costs one
/// retryable 503, not a TTL-long outage (or a false 401) for a valid key.
pub struct RealKeyVerifier {
    keys: Arc<dyn apikeysapi::Keys>,
    ttl: Duration,
    cache: Mutex<CacheState>,
    flights: Mutex<FlightState>,
    global: Arc<tokio::sync::Semaphore>,
}

impl RealKeyVerifier {
    pub fn new(keys: Arc<dyn apikeysapi::Keys>) -> RealKeyVerifier {
        RealKeyVerifier::with_ttl(keys, KEY_CACHE_TTL)
    }

    /// A verifier with an explicit TTL — the test seam (`Duration::ZERO` makes every
    /// cached entry immediately stale, so expiry is testable without sleeping).
    pub fn with_ttl(keys: Arc<dyn apikeysapi::Keys>, ttl: Duration) -> RealKeyVerifier {
        RealKeyVerifier {
            keys,
            ttl,
            cache: Mutex::new(CacheState {
                entries: HashMap::new(),
                sequence: 0,
            }),
            flights: Mutex::new(FlightState {
                locks: HashMap::new(),
                sequence: 0,
                misses: 0,
            }),
            global: Arc::new(tokio::sync::Semaphore::new(KEY_LOOKUP_MAX_IN_FLIGHT)),
        }
    }

    /// Serves `key` from the cache when its entry is younger than the TTL. The lock is
    /// never held across an await.
    fn cached(&self, key: &str) -> Option<Option<KeyRecord>> {
        let cache = self.cache.lock().unwrap();
        match cache.entries.get(key) {
            Some(entry) if entry.inserted_at.elapsed() < self.ttl => Some(entry.record.clone()),
            _ => None,
        }
    }

    /// Caches one authoritative lookup result (present OR absent). First purges expired
    /// entries (`retain`); if the map is still at [`KEY_CACHE_MAX_ENTRIES`], evicts the
    /// single oldest surviving entry (the bounded-memory rule — see the module doc).
    fn insert(&self, key: &str, record: Option<KeyRecord>) {
        let now = Instant::now();
        let mut cache = self.cache.lock().unwrap();
        cache
            .entries
            .retain(|_, entry| now.duration_since(entry.inserted_at) < self.ttl);
        if cache.entries.len() >= KEY_CACHE_MAX_ENTRIES && !cache.entries.contains_key(key) {
            if let Some(oldest) = cache
                .entries
                .iter()
                .min_by_key(|(_, entry)| (entry.inserted_at, entry.sequence))
                .map(|(key, _)| key.clone())
            {
                cache.entries.remove(&oldest);
            }
        }
        cache.sequence = cache.sequence.wrapping_add(1);
        let sequence = cache.sequence;
        cache.entries.insert(
            key.to_string(),
            CacheEntry {
                record,
                inserted_at: now,
                sequence,
            },
        );
    }

    fn flight(&self, key: &str) -> Option<Arc<tokio::sync::Mutex<()>>> {
        let mut flights = self.flights.lock().unwrap();
        flights.misses = flights.misses.wrapping_add(1);
        if flights.misses.is_multiple_of(256) {
            flights.locks.retain(|_, (weak, _)| weak.strong_count() != 0);
        }
        if let Some(lock) = flights.locks.get(key).and_then(|(weak, _)| weak.upgrade()) {
            return Some(lock);
        }
        flights.locks.remove(key);
        if flights.locks.len() >= KEY_CACHE_MAX_ENTRIES {
            flights.locks.retain(|_, (weak, _)| weak.strong_count() != 0);
            if flights.locks.len() >= KEY_CACHE_MAX_ENTRIES {
                return None;
            }
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        flights.sequence = flights.sequence.wrapping_add(1);
        let sequence = flights.sequence;
        flights.locks.insert(key.to_string(), (Arc::downgrade(&lock), sequence));
        Some(lock)
    }
}

#[async_trait]
impl KeyVerifier for RealKeyVerifier {
    async fn lookup(&self, key: &str) -> Result<Option<KeyRecord>, LookupUnavailable> {
        if key.len() > apikeysapi::MAX_KEY_BYTES {
            // An over-length string is definitively NOT a key: secrets are
            // server-generated (`modules/apikeys/src/store.rs::generate_secret`) and
            // well under this cap by construction, and the stored value is a SHA-256
            // digest, never the presented string itself — a credential verdict
            // (→ 401), not an outage.
            return Ok(None);
        }
        if let Some(record) = self.cached(key) {
            return Ok(record);
        }
        let Some(flight) = self.flight(key) else {
            // Flight-lock table saturated under distinct-key spam: a shed, not a
            // verdict — the key may well be valid.
            return Err(LookupUnavailable);
        };
        let _flight_guard = flight.lock_owned().await;
        if let Some(record) = self.cached(key) {
            return Ok(record);
        }
        let Ok(_permit) = self.global.clone().try_acquire_owned() else {
            // Global in-flight cap reached: shed this lookup rather than swamp the
            // capability — again no verdict was reached.
            return Err(LookupUnavailable);
        };
        match self.keys.lookup_key(key.to_string()).await {
            Ok(record) => {
                self.insert(key, record.clone());
                Ok(record)
            }
            Err(err) => {
                tracing::error!(%err, "gateway: api key lookup failed (apikeys unreachable?)");
                Err(LookupUnavailable)
            }
        }
    }
}

/// Resolves the process's [`KeyVerifier`] at gateway `init` (phase 2 — every
/// provider's phase-1 `register`, module or stub, has already run):
///
///   1. the `apikeys.keys` capability, when present → [`RealKeyVerifier`] (TTL-cached);
///   2. else, `APIKEYS_DEV_ALLOW` EXPLICITLY truthy (`1`/`true`/`on`) →
///      [`AllowAllKeyVerifier`] with a loud warning;
///   3. else → **fail startup loudly** (no silent dev fallback — the `resolve_verifier`
///      posture).
pub(crate) fn resolve_key_verifier(ctx: &Context) -> anyhow::Result<Arc<dyn KeyVerifier>> {
    if let Some(keys) = ctx
        .registry()
        .try_require::<dyn apikeysapi::Keys>(apikeysapi::keys_rpc::REGISTRY_KEY)
    {
        return Ok(Arc::new(RealKeyVerifier::new(keys)));
    }
    if dev_allow_explicitly_on() {
        tracing::warn!(
            "gateway: no apikeys.keys capability in this process; APIKEYS_DEV_ALLOW is \
             explicitly set, so falling back to AllowAllKeyVerifier (any presented key \
             resolves to a full policy)"
        );
        return Ok(Arc::new(AllowAllKeyVerifier::new()));
    }
    anyhow::bail!(
        "gateway: no apikeys.keys capability is available in this process — add the \
         apikeys module (monolith) or a remote::Stub::new(\"apikeys\", ..., \
         apikeysrpc::remote_factories()) (split), or set APIKEYS_DEV_ALLOW=1 explicitly \
         to accept any api key in local dev"
    )
}

/// `true` only when `APIKEYS_DEV_ALLOW` is EXPLICITLY set truthy (`1`/`true`/`on`,
/// case-insensitive). Unset is `false` here — skipping the key check is a trust
/// decision, so it follows the gateway's explicit-only convention.
fn dev_allow_explicitly_on() -> bool {
    matches!(
        std::env::var("APIKEYS_DEV_ALLOW"),
        Ok(v) if v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on")
    )
}
