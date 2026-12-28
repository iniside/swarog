//! A deleted account leaves its companies and cannot be added again, and the addresses of ended invitations go.
//!
//! Two subscriptions, in any order and again: an older process takes the deletion under the first one and knows only
//! the rows of `buyers`, so the rows of every table go under a subscription such a process does not have. The shared
//! `user-purge` fire clears the invitations that ended long ago, the counts of mails that count no more and the old mails
//! about requests for approval (`approval_jobs`).

use bus::{Delivery, TxHandler};
use futures::future::BoxFuture;
use sqlx::PgConnection;

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "companies.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PERSON_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "companies.person-deleted.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const INVITATION_SWEEP_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "companies.purge-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

/// How long the address and the name of an ended invitation are kept.
pub(crate) const KEEP_ADDRESS_DAYS: i32 = 30;

/// How long a mail about a request for approval is kept, sent or not.
pub(crate) const KEEP_APPROVAL_MAIL_DAYS: i32 = 30;

/// The rows of each table one fire sweeps; a larger backlog drains over several fires.
pub(crate) const ROWS_PER_FIRE: i64 = 500;

#[derive(serde::Deserialize)]
struct FiredName {
    name: String,
}

pub(crate) struct InvitationSweepHandler;

impl TxHandler for InvitationSweepHandler {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, payload: Vec<u8>) -> BoxFuture<'a, Result<(), bus::Error>> {
        Box::pin(async move {
            let conn = delivery.tx.downcast::<PgConnection>()?;
            let fired: FiredName = serde_json::from_slice(&payload).map_err(bus::Error::from)?;
            if fired.name != schedulerevents::schedule_names::USER_PURGE {
                return Ok(());
            }
            sqlx::query("SELECT companies.sweep_invitations($1, $2), companies.sweep_approval_mails($3, $2)")
                .bind(KEEP_ADDRESS_DAYS)
                .bind(ROWS_PER_FIRE)
                .bind(KEEP_APPROVAL_MAIL_DAYS)
                .execute(conn)
                .await
                .map_err(bus::Error::transport)?;
            Ok(())
        })
    }
}

pub(crate) async fn purge_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT companies.purge_user($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn purge_person(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT companies.purge_account($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;
