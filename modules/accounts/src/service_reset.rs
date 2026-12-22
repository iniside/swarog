//! A forgotten password: the mail with a one-time link, and the new password set through it.

use emailaddress::is_email;
use opsapi::Error;
use url::Url;

use crate::account_mail::reset_mail;
use crate::service_password::check_chosen_password;
use crate::store::one_time::Purpose;
use crate::{internal, store, Service};

/// The one answer to a mailed token that does nothing, whatever the reason.
pub(crate) fn dead_link() -> Error {
    Error::not_found("this link is not valid any more")
}

impl Service {
    /// Mails a reset link to `email` (normalised) when a live account signs in with it and a password, and the
    /// address has quota left. Every address is counted. The count, the token and the mail command commit
    /// together. What it did is for the caller's log only, never for the person who asked.
    pub(crate) async fn mail_reset_link(&self, email: &str, shop: &Url) -> Result<(), Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let admitted = self.store.admit_mail_tx(&mut tx, Purpose::PasswordReset, email).await;
        let Some(admitted) = admitted.map_err(internal)? else {
            return Ok(());
        };
        if is_email(email) {
            let token = store::new_token();
            let language = self
                .store
                .put_reset_token_tx(&mut tx, email, &token)
                .await
                .map_err(internal)?;
            if let Some(language) = language {
                self.send_mail_tx(&mut tx, email, reset_mail(shop, &language, &token))
                    .await?;
            }
        }
        tx.commit().await.map_err(internal)?;
        admitted.report_if_unread();
        Ok(())
    }

    /// Sets `new` as the password of the account `token` was mailed to and ends all its sessions; none is made.
    /// A password the rule refuses leaves the token usable. The address the mail went to is verified by this
    /// when it is still the contact email.
    ///
    /// Lock order as a password change: the user row, then the user's rows. The token is spent under that lock,
    /// so of two calls, or of a call and another password write, only the first finds it.
    pub(crate) async fn reset_password_by_token(&self, token: &str, new: String) -> Result<(), Error> {
        let Ok(_slot) = self.login_slots.clone().try_acquire_owned() else {
            return Err(Error::unavailable("too many concurrent login attempts"));
        };
        let (user_id, emails) = self
            .store
            .one_time_token(Purpose::PasswordReset, token)
            .await
            .map_err(internal)?
            .ok_or_else(dead_link)?;
        let emails: Vec<&str> = emails.iter().map(String::as_str).collect();
        check_chosen_password(&new, &emails)?;
        let hash = self.hash_on_permit(new).await?;

        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        self.store
            .kill_user_families_tx(&mut tx, &user_id)
            .await
            .map_err(internal)?
            .ok_or_else(dead_link)?;
        let mailed_to = self
            .store
            .take_one_time_token_tx(&mut tx, Purpose::PasswordReset, &user_id, token)
            .await
            .map_err(internal)?
            .ok_or_else(dead_link)?;
        self.store
            .set_password_hash_tx(&mut tx, &user_id, &hash)
            .await
            .map_err(internal)?;
        let customer = self.customer_row(&mut *tx, &user_id).await?;
        if customer.contact() == mailed_to {
            self.store
                .verify_contact_email_tx(&mut tx, &user_id, &mailed_to)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)
    }
}
