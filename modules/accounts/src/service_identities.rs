//! What a user signs in with: a verified identity linked to them, and a guest who becomes an account.

use bus::AnyTx;
use opsapi::Error;

use crate::service_agents::AGENT_HAS_NO_CREDENTIALS;
use crate::service_password::check_chosen_password;
use crate::store::{LinkOutcome, StoreError};
use crate::{
    account_suspended, clients, internal, invalid_client, providers, rejected_credential, store, LoginClient,
    PasswordRefusal, Service, GUEST,
};

/// The answer to a user whose sign-in is not a guest's alone: they registered or linked a login meanwhile.
fn not_a_guest() -> Error {
    Error::conflict("not a guest any more")
}

/// A guest who registered.
pub(crate) struct RegisteredGuest {
    pub(crate) session: accountsapi::Session,
    /// Whether the email was their confirmed contact email already.
    pub(crate) email_verified: bool,
}

impl Service {
    /// Attaches an already-verified identity to an EXISTING user: the single
    /// tx-owning, lock-taking, emit-owning authority for linking (the `link` op and
    /// the Epic web-OAuth callback both come here; neither opens a transaction).
    ///
    /// Lock ORDER is part of the contract: the USER lock first, the identity lock
    /// second. The identity lock alone serializes writers of one `(provider,
    /// subject)`, which two links of different providers to the same user never
    /// share — without the user lock both would read "no non-guest identity" under
    /// READ COMMITTED and both would emit `user.promoted`. Any future site taking
    /// both takes them in this order (`external_login` takes only the identity lock,
    /// since it creates a user rather than mutating one).
    ///
    /// The promotion decision is made HERE, from state read under those locks before
    /// the insert, and its event rides the same transaction as the identity row.
    ///
    /// An agent is `Forbidden` here, under the user lock and before any identity row: an
    /// agent holds no login of its own, whichever path asks to link one.
    ///
    /// The user row is held FOR KEY SHARE from before the check of [`Service::allow_lasting_tx`]: a password
    /// change and a reset take that row, not the user lock.
    pub(crate) async fn link_identity(
        &self,
        user_id: &str,
        provider: &str,
        subject: &str,
    ) -> Result<LinkOutcome, Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        self.store.lock_user_tx(&mut tx, user_id).await.map_err(internal)?;
        match self.store.parent_of_tx(&mut tx, user_id).await {
            Ok(None) => {}
            Ok(Some(_)) => {
                tx.rollback().await.ok();
                return Err(Error::forbidden(AGENT_HAS_NO_CREDENTIALS));
            }
            Err(e) => {
                tx.rollback().await.ok();
                return Err(internal(e));
            }
        }
        if !store::is_canonical_uuid(user_id)
            || !self.store.key_share_user_tx(&mut tx, user_id).await.map_err(internal)?
        {
            return Err(Error::not_found("user not found"));
        }
        self.allow_lasting_tx(&mut tx, user_id).await?;
        self.store
            .lock_identity_tx(&mut tx, provider, subject)
            .await
            .map_err(internal)?;
        let had_real = match self.store.has_real_identity_tx(&mut tx, user_id).await {
            Ok(had_real) => had_real,
            Err(e) => {
                tx.rollback().await.ok();
                return Err(internal(e));
            }
        };
        let outcome = match self.store.link_identity_tx(&mut tx, user_id, provider, subject).await {
            Ok(outcome) => outcome,
            Err(StoreError::Taken) => {
                tx.rollback().await.ok();
                return Err(Error::conflict("identity already linked to another user"));
            }
            // Linking writes no user row, so the handle mint is not on this path.
            Err(StoreError::HandleExhausted) => {
                tx.rollback().await.ok();
                return Err(Error::internal("link cannot exhaust a handle"));
            }
            Err(StoreError::Db(e)) => {
                tx.rollback().await.ok();
                return Err(internal(e));
            }
        };
        // A guest's subject always has an owner while its secret verifies: this one registered meanwhile.
        if outcome == LinkOutcome::Linked && provider == GUEST {
            tx.rollback().await.ok();
            return Err(rejected_credential());
        }
        if outcome == LinkOutcome::Linked && !had_real {
            if let Err(err) = self.emit_promoted_tx(&mut tx, user_id, provider).await {
                tx.rollback().await.ok();
                return Err(err);
            }
        }
        tx.commit().await.map_err(internal)?;
        Ok(outcome)
    }

    /// Appends the `user.promoted` durable event on the caller's tx.
    async fn emit_promoted_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        user_id: &str,
        to_provider: &str,
    ) -> Result<(), Error> {
        self.bus
            .emit_tx(
                AnyTx::new(&mut **tx),
                &accountsevents::USER_PROMOTED,
                &accountsevents::UserPromoted {
                    user_id: user_id.to_string(),
                    from_provider: GUEST.to_string(),
                    to_provider: to_provider.to_string(),
                },
            )
            .await
            .map_err(internal)
    }

    /// Turns the guest `user_id` into an account that signs in with `email` and `password`: the same user, who
    /// keeps everything that hangs on the id. In one transaction the guest identities, one-time tokens and personal
    /// access tokens end, so does every session, `user.promoted` is appended and a session for `client` is made.
    /// `language` is one of [`accountsapi::CUSTOMER_LANGUAGES`].
    ///
    /// A user with any other identity, or none, is a `Conflict`, like a taken email; a deleted one is
    /// `Unauthorized`. A refusal changes nothing.
    ///
    /// Lock order: the user's advisory lock, as [`Service::link_identity`] and a deletion, then as a password
    /// change the client row, the user row and the user's rows. What the user is is read under both user locks.
    pub(crate) async fn register_guest(
        &self,
        user_id: &str,
        email: &str,
        password: String,
        language: &str,
        client: LoginClient<'_>,
    ) -> Result<RegisteredGuest, Error> {
        let email = self.registrable(email, &password)?;
        check_chosen_password(&password, &[&email])?;
        let hash = self.hash_on_permit(password).await?;

        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        self.store.lock_user_tx(&mut tx, user_id).await.map_err(internal)?;
        let grants = self
            .store
            .client_allows_tx(
                &mut tx,
                client.client_id,
                clients::grant_for_provider(providers::PASSWORD),
            )
            .await
            .map_err(internal)?
            .filter(|grants| grants.refresh_token || !client.must_refresh)
            .ok_or_else(invalid_client)?;
        let gone = || Error::unauthorized("not signed in");
        self.store
            .kill_user_families_tx(&mut tx, user_id)
            .await
            .map_err(internal)?
            .ok_or_else(gone)?;
        let user = self
            .store
            .customer(&mut *tx, user_id)
            .await
            .map_err(internal)?
            .ok_or_else(gone)?;
        if user.suspended {
            return Err(account_suspended());
        }
        if !user.is_guest {
            return Err(not_a_guest());
        }
        let email_verified = match self
            .store
            .replace_guest_login_tx(&mut tx, user_id, &email, &hash, language)
            .await
        {
            Ok(verified) => verified,
            Err(StoreError::Taken) => return Err(PasswordRefusal::EmailTaken.conflict()),
            Err(StoreError::HandleExhausted) => return Err(PasswordRefusal::NoFreeHandle.conflict()),
            Err(StoreError::Db(e)) => return Err(internal(e)),
        };
        self.emit_promoted_tx(&mut tx, user_id, providers::PASSWORD).await?;
        let (session, _) = self
            .mint_session_tx(
                &mut tx,
                user_id,
                client.client_id,
                grants,
                None,
                client.meta("password"),
            )
            .await?;
        tx.commit().await.map_err(internal)?;
        Ok(RegisteredGuest {
            session,
            email_verified,
        })
    }
}
