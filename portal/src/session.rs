//! The portal's server-side state behind its two cookies: the sign-ins in flight and the
//! signed-in sessions. Both live in memory only, in maps that are capped and swept of expired
//! entries, so anonymous `/login` hits cannot grow memory without bound.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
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

/// A signed-in user's tokens; the browser holds only the cookie naming them.
#[derive(Clone)]
pub(crate) struct Session {
    #[expect(dead_code, reason = "the Lore client reads it")]
    pub(crate) access_token: String,
    #[expect(dead_code, reason = "the refresh and the logout read it")]
    pub(crate) refresh_token: Option<String>,
    pub(crate) handle: String,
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
        Capped { cap: cap.max(1), entries: Mutex::new(HashMap::new()) }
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
            let soonest = entries.iter().min_by_key(|(_, entry)| entry.expires).map(|(k, _)| k.clone());
            if let Some(soonest) = soonest {
                entries.remove(&soonest);
            }
        }
        entries.insert(key, Entry { value, expires });
    }

    /// Removes the entry under `key` and answers its value when it is live.
    pub(crate) fn take(&self, key: &str, now: Instant) -> Option<V> {
        self.lock().remove(key).filter(|entry| entry.expires > now).map(|entry| entry.value)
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
