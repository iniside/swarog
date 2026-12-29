//! The check of an operation that leaves its caller something which outlives their sessions: a linked login, a
//! personal access token, a session of an agent.

use accountsapi::TOKEN_STATE_MAX_AGE;
use opsapi::Error;
use sqlx::PgConnection;

use crate::{account_suspended, internal, Service};

/// The answer while an access token from before the sessions ended may still pass a gateway.
fn sessions_just_ended() -> Error {
    Error::unavailable(format!(
        "every session of this account ended a moment ago, and a new session has to wait for this too; \
         try again in {} seconds",
        TOKEN_STATE_MAX_AGE.as_secs()
    ))
}

impl Service {
    /// Refuses `user_id` when suspended, and with `Unavailable` while their newest user revocation is at most
    /// [`TOKEN_STATE_MAX_AGE`] old: a gateway may verify with a snapshot from before it, and an operation is told
    /// the user, not which token called, so a session made after the revocation waits too. The end of one session
    /// is no user revocation.
    ///
    /// The caller holds the user's row lock, FOR KEY SHARE at least, taken by an earlier statement: whatever ends
    /// every session holds that row FOR UPDATE until it commits, so its revocation is seen here or comes after the
    /// caller's commit.
    pub(crate) async fn allow_lasting_tx(&self, conn: &mut PgConnection, user_id: &str) -> Result<(), Error> {
        let (suspended, just_revoked) = self
            .store
            .lasting_refusals_tx(conn, user_id, TOKEN_STATE_MAX_AGE)
            .await
            .map_err(internal)?;
        if suspended {
            return Err(account_suspended());
        }
        if just_revoked {
            return Err(sessions_just_ended());
        }
        Ok(())
    }
}
