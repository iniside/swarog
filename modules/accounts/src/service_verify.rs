//! Proof that a customer reads the mailbox of their contact email: the mail with a one-time link, and the address
//! marked verified through it. It never touches how anyone signs in.

use opsapi::Error;
use url::Url;

use crate::account_mail::{mailable, verification_mail};
use crate::service_reset::dead_link;
use crate::store::customer::CustomerRow;
use crate::store::one_time::Purpose;
use crate::{account_suspended, internal, store, Service};

/// The contact email of `row` when a verification mail may go to it. A refusal is about the caller's own profile.
fn address_to_verify(row: &CustomerRow) -> Result<&str, Error> {
    if row.suspended {
        return Err(account_suspended());
    }
    let email = row.contact();
    if email.is_empty() {
        return Err(Error::invalid("the profile has no contact email"));
    }
    if row.verified_at().is_some() {
        return Err(Error::conflict("the contact email is verified already"));
    }
    if !mailable(email) {
        return Err(Error::invalid("no mail can be sent to the contact email"));
    }
    Ok(email)
}

impl Service {
    /// Refuses a user with no address to verify, from their own profile alone: whether the address has quota
    /// left is not told, since other people's requests spend it too.
    pub(crate) async fn check_verifiable(&self, user_id: &str) -> Result<(), Error> {
        let row = self.customer_row(&self.store.pool, user_id).await?;
        address_to_verify(&row).map(drop)
    }

    /// Mails a verification link to the contact email of `user_id`, when that address has quota left. The count,
    /// the token and the mail command commit together, or none does when the profile changed meanwhile.
    pub(crate) async fn mail_verification_link(&self, user_id: &str, shop: &Url) -> Result<(), Error> {
        let seen = self.customer_row(&self.store.pool, user_id).await?;
        let email = address_to_verify(&seen)?;
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let admitted = self
            .store
            .admit_mail_tx(&mut tx, Purpose::EmailVerification, email)
            .await;
        let Some(admitted) = admitted.map_err(internal)? else {
            return Ok(());
        };
        self.store.lock_user_row_tx(&mut tx, user_id).await.map_err(internal)?;
        let row = self.customer_row(&mut *tx, user_id).await?;
        if address_to_verify(&row)? != email {
            return Ok(());
        }
        let token = store::new_token();
        self.store
            .put_verification_token_tx(&mut tx, user_id, email, &token)
            .await
            .map_err(internal)?;
        self.send_mail_tx(&mut tx, email, verification_mail(shop, &row.language, &token))
            .await?;
        tx.commit().await.map_err(internal)?;
        admitted.report_if_unread();
        Ok(())
    }

    /// Marks the address `token` was mailed to verified while it is still the contact email of the user it was
    /// mailed for. The token is spent under the user row lock, so of two calls only the first finds it.
    pub(crate) async fn verify_email_by_token(&self, token: &str) -> Result<(), Error> {
        let (user_id, _) = self
            .store
            .one_time_token(Purpose::EmailVerification, token)
            .await
            .map_err(internal)?
            .ok_or_else(dead_link)?;
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        if !self.store.lock_user_row_tx(&mut tx, &user_id).await.map_err(internal)? {
            return Err(dead_link());
        }
        let mailed_to = self
            .store
            .take_one_time_token_tx(&mut tx, Purpose::EmailVerification, &user_id, token)
            .await
            .map_err(internal)?
            .ok_or_else(dead_link)?;
        if self.customer_row(&mut *tx, &user_id).await?.contact() != mailed_to {
            return Err(dead_link());
        }
        self.store
            .verify_contact_email_tx(&mut tx, &user_id, &mailed_to)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }
}
