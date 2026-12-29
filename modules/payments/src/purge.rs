//! A deleted account is marked, so nothing is stored for it afterwards, and what is kept of it goes.

use sqlx::PgConnection;

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "payments.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// Takes the methods and customers of the account out, whether or not the mark is there yet.
pub(crate) const USER_DELETED_METHODS_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "payments.user-deleted-methods.v1",
    start: bus::StartPosition::Genesis,
};

/// Cancels the charges of the account that were never sent and those that need the person.
pub(crate) const USER_DELETED_CHARGES_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "payments.user-deleted-charges.v1",
    start: bus::StartPosition::Genesis,
};

/// Closes the payment pages of the account.
pub(crate) const USER_DELETED_PAGES_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "payments.user-deleted-pages.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) async fn purge_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT payments.purge_user($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;
