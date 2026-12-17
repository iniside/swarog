//! A session's token for one repository: the login access token exchanged for a token of that
//! repository's resource, cached per session until it or the login access token expires (D4).
//! A repository the user may not read, or one the issuer does not know, is not found (D6).

use std::time::Instant;

use super::{deadline, AuthError};
use crate::session::{Exchanged, Session, MAX_EXCHANGED};
use crate::Portal;

/// Why a repository's token could not be had, as the page that answers it.
#[derive(Debug)]
pub(crate) enum RepoError {
    /// `access_denied` or `invalid_target`: the same page for a repository the user may not read
    /// and one that does not exist, so the answer is no existence oracle.
    NotFound,
    /// The issuer timed out or is down: the retry page.
    Unavailable(AuthError),
    /// Any other refusal or an unusable answer.
    Failed(AuthError),
}

impl From<AuthError> for RepoError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Refused(code) if code == "access_denied" || code == "invalid_target" => RepoError::NotFound,
            AuthError::Timeout | AuthError::Unreachable(_) => RepoError::Unavailable(error),
            other => RepoError::Failed(other),
        }
    }
}

/// The session's token for `repository` (its hex id) at `now`: the cached one while it
/// lives, else a fresh exchange, cached until it or the login access token expires, whichever
/// comes first. A failed exchange is not cached.
pub(crate) async fn repo_token(
    portal: &Portal,
    session: &Session,
    repository: &str,
    now: Instant,
) -> Result<String, RepoError> {
    if let Some(hit) = cached(session, repository, now) {
        return Ok(hit);
    }
    let (access_token, login_expires) = {
        let login = session.login.lock().await;
        (login.access_token.clone(), login.expires)
    };
    let resource = portal.config.repo_resource(repository);
    let tokens = match portal.issuer.exchange(&portal.config, &access_token, &resource).await {
        Ok(tokens) => tokens,
        Err(error) => {
            tracing::warn!("the token exchange for repository {repository} ({resource}) failed: {error}");
            return Err(error.into());
        }
    };
    let expires = deadline(now, tokens.expires_in).map_or(login_expires, |expires| expires.min(login_expires));
    if expires > now {
        let mut exchanged = lock(session);
        if exchanged.len() >= MAX_EXCHANGED {
            exchanged.retain(|_, entry| entry.expires > now);
        }
        if exchanged.len() >= MAX_EXCHANGED {
            exchanged.clear();
        }
        let entry = Exchanged {
            token: tokens.access_token.clone(),
            expires,
        };
        exchanged.insert(repository.to_string(), entry);
    }
    Ok(tokens.access_token)
}

fn lock(session: &Session) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Exchanged>> {
    session
        .exchanged
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The live cached token for `repository`; an expired one is dropped.
fn cached(session: &Session, repository: &str, now: Instant) -> Option<String> {
    let mut exchanged = lock(session);
    match exchanged.get(repository) {
        Some(entry) if entry.expires > now => Some(entry.token.clone()),
        Some(_) => {
            exchanged.remove(repository);
            None
        }
        None => None,
    }
}
