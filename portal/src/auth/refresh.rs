//! Keeps a session's login fresh: an access token that expires within [`REFRESH_MARGIN`] is
//! refreshed before the request goes on, and a refused refresh ends the session (D4).

use std::time::Instant;

use super::{deadline, AuthError};
use crate::session::{Session, REFRESH_MARGIN};
use crate::Portal;

/// What a request finds after [`keep_fresh`].
pub(crate) enum Fresh {
    /// The login's access token is live.
    Ready,
    /// The session is over and gone from the session map.
    Ended,
    /// The issuer could not be reached and the access token has expired; the session stays.
    Unavailable(AuthError),
}

/// Refreshes the login of the session `id` when its access token expires within
/// [`REFRESH_MARGIN`] of `clock()`, and moves the session's deadline with it. The time is read
/// once the login lock is held, so a request that waited behind another's refresh judges the
/// login as that refresh left it, at the time it got the lock. An issuer outage (a timeout, no
/// connection, a 5xx, a 429, an OAuth `temporarily_unavailable` or `slow_down`, or a 4xx with no
/// OAuth error) keeps the session: the request goes on while
/// the old access token lives, else it gets the retry page. A refused or unusable refresh, or an
/// expired login with no refresh token, ends the session.
pub(crate) async fn keep_fresh(portal: &Portal, id: &str, session: &Session, clock: impl Fn() -> Instant) -> Fresh {
    let mut login = session.login.lock().await;
    let now = clock();
    if login.expires > now + REFRESH_MARGIN {
        return Fresh::Ready;
    }
    let Some(refresh_token) = login.refresh_token.clone() else {
        if login.expires > now {
            return Fresh::Ready;
        }
        portal.sessions.take(id, now);
        return Fresh::Ended;
    };
    let error = match portal.issuer.refresh(&portal.config, &refresh_token).await {
        Ok(tokens) => match deadline(now, tokens.expires_in) {
            Some(expires) => {
                login.access_token = tokens.access_token;
                login.refresh_token = tokens.refresh_token.or(Some(refresh_token));
                login.expires = expires;
                portal.sessions.extend(id, login.session_deadline(now), now);
                return Fresh::Ready;
            }
            None => AuthError::Invalid(format!("expires_in {} is out of range", tokens.expires_in)),
        },
        Err(error) => error,
    };
    match error {
        AuthError::Timeout | AuthError::Unreachable(_) => {
            tracing::warn!("refresh failed, the session stays: {error}");
            if login.expires > now {
                Fresh::Ready
            } else {
                Fresh::Unavailable(error)
            }
        }
        AuthError::Refused(_) | AuthError::Invalid(_) => {
            tracing::warn!("refresh failed, the session ends: {error}");
            portal.sessions.take(id, now);
            Fresh::Ended
        }
    }
}
