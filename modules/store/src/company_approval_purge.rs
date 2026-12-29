//! What people wrote about requests for approval goes: with their account, and some time after a request ended. The texts of
//! the extras in their orders go with the account too.

use sqlx::PgConnection;

/// `Genesis`, so an account deleted before the subscription existed is marked too.
pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "store.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// How long the notes and comments of an ended request are kept.
const KEEP_TEXTS: std::time::Duration = std::time::Duration::from_secs(90 * 24 * 60 * 60);

/// The requests one fire empties; a larger backlog drains over several fires.
pub(crate) const REQUESTS_PER_FIRE: i64 = 256;

/// Withdraws the open requests of the account, empties what it wrote, in its orders too, and leaves a mark that stops a late write.
pub(crate) async fn purge_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT store.purge_texts_of($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn empty_ended_on(conn: &mut PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT store.empty_ended_approvals($1, $2)")
        .bind(KEEP_TEXTS.as_secs_f64())
        .bind(REQUESTS_PER_FIRE)
        .fetch_one(conn)
        .await
}

#[cfg(test)]
#[path = "company_approval_purge_tests.rs"]
mod tests;
