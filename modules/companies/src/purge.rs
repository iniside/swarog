//! A deleted account leaves its companies and cannot be added again.
//!
//! Two subscriptions, in any order and again: an older process takes the deletion under the first one and knows only
//! the rows of `buyers`, so the rows of every table go under a subscription such a process does not have.

use sqlx::PgConnection;

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "companies.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PERSON_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "companies.person-deleted.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) async fn purge_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT companies.purge_user($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn purge_person(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT companies.purge_person($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;
