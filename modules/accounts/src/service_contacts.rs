//! Where a mail to a user may go ([`accountsapi::Contacts`]). No error or log here names an address.

use accountsapi::UserContact;
use async_trait::async_trait;
use opsapi::Error;

use crate::{internal, Service};

#[async_trait]
impl accountsapi::Contacts for Service {
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error> {
        let row = self
            .store
            .customer(&self.store.pool, &user_id)
            .await
            .map_err(internal)?;
        let reachable = row.filter(|r| !r.is_agent && !r.suspended && !r.contact().is_empty());
        Ok(reachable.map_or(UserContact::NoAddress, |row| UserContact::Address {
            email: row.contact().to_string(),
            verified: row.verified_at().is_some(),
            language: row.language,
            guest: Some(row.is_guest),
        }))
    }
}
