//! The anonymous client's tokens (`client_credentials`), shared by every visitor: one per
//! repository and the list-only token. Each is cached at most [`PUBLIC_TTL`] and never past its own
//! expiry, so a repository made private stops being served within [`PUBLIC_TTL`].

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::exchange::RepoError;
use super::{deadline, AuthError};
use crate::Portal;

/// The longest an anonymous token is served from the cache.
pub(crate) const PUBLIC_TTL: Duration = Duration::from_secs(60);
/// The most anonymous tokens cached at once.
pub(crate) const MAX_PUBLIC: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    List,
    Repository(String),
}

struct Cached {
    token: String,
    expires: Instant,
}

/// The cached anonymous tokens.
#[derive(Default)]
pub(crate) struct PublicTokens {
    entries: Mutex<HashMap<Key, Cached>>,
}

impl PublicTokens {
    fn lock(&self) -> MutexGuard<'_, HashMap<Key, Cached>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live token under `key`; an expired one is dropped.
    fn cached(&self, key: &Key, now: Instant) -> Option<String> {
        let mut entries = self.lock();
        match entries.get(key) {
            Some(entry) if entry.expires > now => Some(entry.token.clone()),
            Some(_) => {
                entries.remove(key);
                None
            }
            None => None,
        }
    }

    fn store(&self, key: Key, token: String, expires: Instant, now: Instant) {
        let mut entries = self.lock();
        if entries.len() >= MAX_PUBLIC {
            entries.retain(|_, entry| entry.expires > now);
        }
        if entries.len() >= MAX_PUBLIC {
            entries.clear();
        }
        entries.insert(key, Cached { token, expires });
    }

    /// How many tokens are cached.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().len()
    }
}

/// The anonymous token for `repository` (its hex id) at `now`: [`RepoError::NotFound`] when the
/// anonymous client may not read it, or when no anonymous client is configured.
pub(crate) async fn repo_token(portal: &Portal, repository: &str, now: Instant) -> Result<String, RepoError> {
    let resource = portal.config.repo_resource(repository);
    match token(portal, Key::Repository(repository.to_string()), Some(&resource), now).await {
        Some(Ok(token)) => Ok(token),
        Some(Err(error)) => {
            tracing::warn!("the anonymous token for repository {repository} ({resource}) failed: {error}");
            Err(error.into())
        }
        None => Err(RepoError::NotFound),
    }
}

/// The list-only token at `now`; `None` when the issuer refuses it `access_denied` (the anonymous
/// client holds no repository) or when no anonymous client is configured.
pub(crate) async fn list_token(portal: &Portal, now: Instant) -> Result<Option<String>, RepoError> {
    match token(portal, Key::List, None, now).await {
        Some(Ok(token)) => Ok(Some(token)),
        Some(Err(AuthError::Refused(code))) if code == "access_denied" => Ok(None),
        Some(Err(error)) => {
            tracing::warn!("the anonymous list token failed: {error}");
            Err(error.into())
        }
        None => Ok(None),
    }
}

/// The cached token under `key`, else a fresh `client_credentials` call cached until
/// [`PUBLIC_TTL`] or its expiry, whichever comes first; a refusal is not cached. `None` when no
/// anonymous client is configured.
async fn token(portal: &Portal, key: Key, resource: Option<&str>, now: Instant) -> Option<Result<String, AuthError>> {
    let client = portal.config.public_client.as_ref()?;
    if let Some(hit) = portal.public_tokens.cached(&key, now) {
        return Some(Ok(hit));
    }
    let tokens = match portal.issuer.client_credentials(&portal.config, client, resource).await {
        Ok(tokens) => tokens,
        Err(error) => return Some(Err(error)),
    };
    let ttl = now + PUBLIC_TTL;
    let expires = deadline(now, tokens.expires_in).map_or(ttl, |expires| expires.min(ttl));
    if expires > now {
        portal.public_tokens.store(key, tokens.access_token.clone(), expires, now);
    }
    Some(Ok(tokens.access_token))
}
