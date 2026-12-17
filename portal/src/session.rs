//! The portal's server-side state behind its two cookies: the sign-ins in flight and the
//! signed-in sessions. Both live in memory only, in maps that are capped and swept of expired
//! entries, so anonymous `/login` hits cannot grow memory without bound.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use rand::RngCore as _;

/// Names the sign-in in flight.
pub(crate) const LOGIN_COOKIE: &str = "portal_login";
/// Names the signed-in session.
pub(crate) const SESSION_COOKIE: &str = "portal_session";
/// How long a sign-in may take from `/login` to `/callback`.
pub(crate) const LOGIN_TTL: Duration = Duration::from_secs(600);
/// At most this many sign-ins are in flight.
pub(crate) const MAX_LOGINS: usize = 10_000;
/// At most this many sessions are live.
pub(crate) const MAX_SESSIONS: usize = 10_000;
/// A session that can refresh lives this long past its sign-in or its last refresh.
pub(crate) const SESSION_IDLE: Duration = Duration::from_secs(12 * 60 * 60);
/// A login access token is refreshed once it expires within this margin.
pub(crate) const REFRESH_MARGIN: Duration = Duration::from_secs(60);
/// At most this many repositories' exchanged tokens are cached per session.
pub(crate) const MAX_EXCHANGED: usize = 256;

/// 32 bytes from the OS generator, base64url: a cookie value, a PKCE verifier, a `state` or a
/// `nonce`.
pub(crate) fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A sign-in in flight: what the callback must match and where it lands.
pub(crate) struct PreLogin {
    pub(crate) state: String,
    pub(crate) nonce: String,
    pub(crate) verifier: String,
    pub(crate) return_to: String,
}

/// Cached display profile hydrated on sign-in and updated by `/profile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProfileCache {
    pub(crate) profile_name: Option<String>,
    pub(crate) show_profile_name: bool,
}

/// A signed-in user; the browser holds only the cookie naming the session.
pub(crate) struct Session {
    /// The id token's `sub`: the user id lorehub and review name the user by.
    pub(crate) user_id: String,
    pub(crate) handle: String,
    /// The id token's `sid`: the Swarog session family id when issued.
    pub(crate) sid: Option<String>,
    /// What every form this session posts carries; a cross-site page cannot read it.
    pub(crate) csrf: String,
    /// The login tokens. A refresh holds this lock, so two requests never spend one refresh
    /// token twice.
    pub(crate) login: tokio::sync::Mutex<Login>,
    /// Each repository's exchanged token, keyed by the repository id.
    pub(crate) exchanged: Mutex<HashMap<String, Exchanged>>,
    /// Cached `accounts.me` profile display settings.
    pub(crate) profile: Mutex<Option<ProfileCache>>,
}

impl Session {
    #[cfg(test)]
    pub(crate) fn new(user_id: String, handle: String, login: Login) -> Arc<Session> {
        Self::with_sid(user_id, handle, None, login)
    }

    pub(crate) fn with_sid(user_id: String, handle: String, sid: Option<String>, login: Login) -> Arc<Session> {
        Arc::new(Session {
            user_id,
            handle,
            sid,
            csrf: random_token(),
            login: tokio::sync::Mutex::new(login),
            exchanged: Mutex::new(HashMap::new()),
            profile: Mutex::new(None),
        })
    }

    pub(crate) fn profile_cache(&self) -> Option<ProfileCache> {
        self.profile
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn set_profile_cache(&self, profile: Option<ProfileCache>) {
        *self.profile.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = profile;
    }

    pub(crate) fn profile_name(&self) -> Option<String> {
        self.profile
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(|p| p.profile_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }
}

/// The tokens of the sign-in itself, for the issuer's login audience.
pub(crate) struct Login {
    pub(crate) access_token: String,
    pub(crate) refresh_token: Option<String>,
    /// When `access_token` expires.
    pub(crate) expires: Instant,
}

impl Login {
    /// Until when the session holding this login lives: [`SESSION_IDLE`] from `now` when it
    /// can refresh, else until its access token expires.
    pub(crate) fn session_deadline(&self, now: Instant) -> Instant {
        match &self.refresh_token {
            Some(_) => self.expires.max(now + SESSION_IDLE),
            None => self.expires,
        }
    }
}

/// A repository's exchanged token, never kept past the login access token it came from.
#[derive(Clone)]
pub(crate) struct Exchanged {
    pub(crate) token: String,
    pub(crate) expires: Instant,
}

struct Entry<V> {
    value: V,
    expires: Instant,
}

/// A map of expiring entries whose size never passes its cap.
pub(crate) struct Capped<V> {
    cap: usize,
    entries: Mutex<HashMap<String, Entry<V>>>,
}

impl<V> Capped<V> {
    pub(crate) fn new(cap: usize) -> Self {
        Capped {
            cap: cap.max(1),
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Entry<V>>> {
        self.entries.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Stores `value` under `key` until `expires`. At the cap the expired entries go first,
    /// then the entry that expires soonest.
    pub(crate) fn insert(&self, key: String, value: V, expires: Instant, now: Instant) {
        let mut entries = self.lock();
        if entries.len() >= self.cap {
            entries.retain(|_, entry| entry.expires > now);
        }
        if entries.len() >= self.cap {
            let soonest = entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires)
                .map(|(k, _)| k.clone());
            if let Some(soonest) = soonest {
                entries.remove(&soonest);
            }
        }
        entries.insert(key, Entry { value, expires });
    }

    /// Moves the live entry under `key` to expire at `expires`.
    pub(crate) fn extend(&self, key: &str, expires: Instant, now: Instant) {
        if let Some(entry) = self.lock().get_mut(key).filter(|entry| entry.expires > now) {
            entry.expires = expires;
        }
    }

    /// Removes the entry under `key` and answers its value when it is live.
    pub(crate) fn take(&self, key: &str, now: Instant) -> Option<V> {
        self.lock()
            .remove(key)
            .filter(|entry| entry.expires > now)
            .map(|entry| entry.value)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().len()
    }
}

impl<V: Clone> Capped<V> {
    /// The live value under `key`; an expired entry is dropped.
    pub(crate) fn get(&self, key: &str, now: Instant) -> Option<V> {
        let mut entries = self.lock();
        match entries.get(key) {
            Some(entry) if entry.expires > now => Some(entry.value.clone()),
            Some(_) => {
                entries.remove(key);
                None
            }
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expired_entry_is_never_answered() {
        let now = Instant::now();
        let map = Capped::new(4);
        map.insert("a".into(), 1, now + Duration::from_secs(10), now);
        map.insert("b".into(), 2, now + Duration::from_secs(10), now);
        let later = now + Duration::from_secs(10);
        assert_eq!(map.get("a", later), None);
        assert_eq!(map.len(), 1, "get drops the expired entry");
        assert_eq!(map.take("b", later), None);
        assert_eq!(map.len(), 0);
    }

    #[test]
    fn at_the_cap_expired_entries_go_first_then_the_soonest_to_expire() {
        let now = Instant::now();
        let secs = |s| now + Duration::from_secs(s);
        let map = Capped::new(3);
        map.insert("expired".into(), 0, secs(1), now);
        map.insert("soon".into(), 1, secs(20), now);
        map.insert("late".into(), 2, secs(30), now);
        let later = secs(5);
        map.insert("d".into(), 3, secs(40), later);
        assert_eq!(map.len(), 3);
        assert_eq!(map.get("soon", later), Some(1), "an expired entry made room");
        map.insert("e".into(), 4, secs(50), later);
        assert_eq!(map.len(), 3);
        assert_eq!(map.get("soon", later), None, "the soonest to expire made room");
        assert_eq!(map.get("late", later), Some(2));
        assert_eq!(map.get("e", later), Some(4));
    }
}
