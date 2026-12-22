//! The customer's own profile ([`accountsapi::CustomerProfile`]). No error or log here repeats a value.

use accountsapi::{CustomerDetails, CustomerProfileView, CUSTOMER_LANGUAGES, MAX_PERSON_NAME_BYTES, MAX_PHONE_BYTES};
use async_trait::async_trait;
use opsapi::{Error, Identity};

use crate::store::customer::CustomerRow;
use crate::{account_suspended, email_within_cap, internal, normalize_email, store, Service};

/// Whether `c` is a control character or one that shows nothing or reorders the text around it, such as a
/// zero-width space or a right-to-left override.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Whether `s`, already normalised, is one bare email address: no name, list, quoting or space.
pub(crate) fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    let refused = |c: char| c.is_whitespace() || is_hidden(c) || "@<>()[]\\,;:\"".contains(c);
    email_within_cap(s)
        && local.split('.').all(|part| !part.is_empty() && !part.contains(refused))
        && domain.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

fn text(field: &str, raw: &str, cap: usize) -> Result<String, Error> {
    if raw.chars().any(is_hidden) {
        return Err(Error::invalid(format!(
            "{field} cannot contain control or invisible characters"
        )));
    }
    let value = raw.trim();
    if value.len() > cap {
        return Err(Error::invalid(format!("{field} too long")));
    }
    Ok(value.to_string())
}

/// `details` as they are stored, or the first field that is malformed.
fn checked(details: &CustomerDetails) -> Result<CustomerDetails, Error> {
    let contact_email = normalize_email(&text(
        "contact email",
        &details.contact_email,
        accountsapi::MAX_EMAIL_BYTES,
    )?);
    if !contact_email.is_empty() && !is_email(&contact_email) {
        return Err(Error::invalid("contact email is not an email address"));
    }
    let phone = text("phone", &details.phone, MAX_PHONE_BYTES)?;
    let dialable = |c: char| c.is_ascii_digit() || " +-./()".contains(c);
    if !phone.is_empty() && (!phone.chars().all(dialable) || !phone.contains(|c: char| c.is_ascii_digit())) {
        return Err(Error::invalid("phone is not a phone number"));
    }
    if !details.language.is_empty() && !CUSTOMER_LANGUAGES.contains(&details.language.as_str()) {
        return Err(Error::invalid("unknown language"));
    }
    Ok(CustomerDetails {
        contact_email,
        first_name: text("first name", &details.first_name, MAX_PERSON_NAME_BYTES)?,
        last_name: text("last name", &details.last_name, MAX_PERSON_NAME_BYTES)?,
        phone,
        language: details.language.clone(),
    })
}

impl CustomerRow {
    /// The email the account signs in with: the oldest password identity whose subject is one.
    fn sign_in_email(&self) -> Option<&str> {
        self.sign_in_subjects.iter().map(String::as_str).find(|s| is_email(s))
    }

    /// The contact email: the sign-in email of an account that has one, else the saved address.
    pub(crate) fn contact(&self) -> &str {
        self.sign_in_email().unwrap_or(&self.contact_email)
    }
}

impl Service {
    /// The caller's row, read on `db`; an agent, which is no customer, is `Forbidden`.
    pub(crate) async fn customer_row(
        &self,
        db: impl sqlx::PgExecutor<'_>,
        user_id: &str,
    ) -> Result<CustomerRow, Error> {
        let row = self
            .store
            .customer(db, user_id)
            .await
            .map_err(internal)?
            .ok_or_else(user_not_found)?;
        if row.is_agent {
            return Err(Error::forbidden("an agent has no customer profile"));
        }
        Ok(row)
    }
}

fn user_not_found() -> Error {
    Error::not_found("user not found")
}

fn view(read_only: bool, details: CustomerDetails, verified_at: Option<String>) -> CustomerProfileView {
    CustomerProfileView {
        contact_email: details.contact_email,
        contact_email_read_only: read_only,
        contact_email_verified_at: verified_at,
        first_name: details.first_name,
        last_name: details.last_name,
        phone: details.phone,
        language: details.language,
    }
}

#[async_trait]
impl accountsapi::CustomerProfile for Service {
    async fn customer_profile(&self, identity: Identity) -> Result<CustomerProfileView, Error> {
        let pid = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        let row = self.customer_row(&self.store.pool, pid).await?;
        let read_only = row.sign_in_email().is_some();
        let contact_email = row.contact().to_string();
        let verified_at = row.email_verified_at.filter(|_| contact_email == row.contact_email);
        let details = CustomerDetails {
            contact_email,
            first_name: row.first_name,
            last_name: row.last_name,
            phone: row.phone,
            language: row.language,
        };
        Ok(view(read_only, details, verified_at))
    }

    async fn update_customer_profile(
        &self,
        identity: Identity,
        details: Option<CustomerDetails>,
    ) -> Result<CustomerProfileView, Error> {
        let pid = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        let details = details.ok_or_else(|| Error::invalid("details are required"))?;
        let mut details = checked(&details)?;
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        if !store::is_canonical_uuid(pid) || !self.store.lock_user_row_tx(&mut tx, pid).await.map_err(internal)? {
            return Err(user_not_found());
        }
        let row = self.customer_row(&mut *tx, pid).await?;
        if row.suspended {
            return Err(account_suspended());
        }
        let sign_in = row.sign_in_email();
        if let Some(email) = sign_in {
            if !details.contact_email.is_empty() && details.contact_email != normalize_email(email) {
                return Err(Error::invalid("the contact email of this account is its sign-in email"));
            }
            details.contact_email = email.to_string();
        }
        let verified_at = self
            .store
            .save_customer_tx(&mut tx, pid, &details)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(view(sign_in.is_some(), details, verified_at))
    }
}
