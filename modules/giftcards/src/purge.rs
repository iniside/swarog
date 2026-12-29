//! A deleted account is marked, so nothing is stored for it afterwards, and its cards are closed.

use sqlx::PgConnection;

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "giftcards.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// Closes the cards of the account, whether or not the mark is there yet.
pub(crate) const USER_DELETED_CARDS_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "giftcards.user-deleted-cards.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) async fn purge_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT giftcards.purge_user($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn close_cards(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT giftcards.close_cards($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;
