//! The rule for a password a person chooses, and the change of one's own password.

use opsapi::Error;

use crate::{clients, internal, invalid_client, normalize_email, password_within_cap, providers, LoginClient, Service};

const MIN_PASSWORD_CHARS: usize = 10;

/// Refuses `password` for an account that signs in with `emails` unless it follows the rule. It is asked
/// only when a person sets a password: never at sign-in, and never for one the server generates.
pub(crate) fn check_chosen_password(password: &str, emails: &[&str]) -> Result<(), Error> {
    if !password_within_cap(password) {
        return Err(Error::invalid("password too long"));
    }
    let has = |wanted: fn(char) -> bool| password.chars().any(wanted);
    if password.chars().count() < MIN_PASSWORD_CHARS
        || !has(char::is_uppercase)
        || !has(char::is_lowercase)
        || !has(|c| c.is_ascii_digit())
    {
        return Err(Error::invalid(format!(
            "password must have at least {MIN_PASSWORD_CHARS} characters, with an upper case letter, \
             a lower case letter and a digit"
        )));
    }
    if emails.contains(&normalize_email(password).as_str()) {
        return Err(Error::invalid("password cannot be the email"));
    }
    Ok(())
}

/// `Forbidden` rather than the sign-in's `Unauthorized`: the caller's session is fine and a refresh would
/// not help.
fn wrong_password() -> Error {
    Error::forbidden("the current password is wrong")
}

impl Service {
    /// Sets the user's password to `new` when `current` is the present one, ends every session they have and
    /// answers a new one for `client`, all in one transaction. An account that signs in with no password is a
    /// `Conflict`.
    ///
    /// The hash `current` matched must still be stored once the user row is locked, so a password set
    /// meanwhile, by an operator reset or another change, is never overwritten. Lock order as a login's
    /// ([`Service::issue_session_tx`]): the client row, the user row, then the user's rows.
    pub(crate) async fn change_password(
        &self,
        user_id: &str,
        current: String,
        new: String,
        client: LoginClient<'_>,
    ) -> Result<accountsapi::Session, Error> {
        let Ok(_slot) = self.login_slots.clone().try_acquire_owned() else {
            return Err(Error::unavailable("too many concurrent login attempts"));
        };
        let identities = self.store.password_hashes(user_id).await.map_err(internal)?;
        if identities.is_empty() {
            return Err(Error::conflict("this account signs in without a password"));
        }
        let emails: Vec<&str> = identities.iter().map(|(email, _)| email.as_str()).collect();
        check_chosen_password(&new, &emails)?;
        let (email, old_hash) = self
            .identity_matching(&identities, &current)
            .await?
            .ok_or_else(wrong_password)?;
        let new_hash = self.hash_on_permit(new).await?;

        let mut tx = self.store.pool.begin().await.map_err(internal)?;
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
        self.store
            .kill_user_families_tx(&mut tx, user_id)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found("user not found"))?;
        let unchanged = self
            .store
            .stamp_identity_used_tx(&mut tx, providers::PASSWORD, email, user_id, Some(old_hash))
            .await
            .map_err(internal)?;
        if !unchanged {
            return Err(wrong_password());
        }
        self.store
            .set_password_hash_tx(&mut tx, user_id, &new_hash)
            .await
            .map_err(internal)?;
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
        Ok(session)
    }

    /// The first of `identities` (email and hash) `password` matches; equal hashes are verified once.
    async fn identity_matching<'a>(
        &self,
        identities: &'a [(String, String)],
        password: &str,
    ) -> Result<Option<(&'a str, &'a str)>, Error> {
        if !password_within_cap(password) {
            return Ok(None);
        }
        for (i, (email, hash)) in identities.iter().enumerate() {
            let tried = identities[..i].iter().any(|(_, earlier)| earlier == hash);
            if !tried && self.verify_on_permit(hash.clone(), password.to_string()).await? {
                return Ok(Some((email, hash)));
            }
        }
        Ok(None)
    }
}
