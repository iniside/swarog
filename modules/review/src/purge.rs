//! Purge (R4, R5). `user.deleted` and `lorehub.repository_changed` only write tombstones, in the
//! delivery transaction; the `user-purge` fire drains them, at most [`MRS_PER_FIRE`] merge
//! requests a fire. A repository sweep deletes the repository's merge requests, merge checks and build statuses
//! under its lock; a user sweep deletes the user's merge requests, viewed files and draft comments, clears
//! the handle on their comments and reviewer rows and their name on build statuses, takes them out of the code owners, under the user's lock and the locks of the
//! repositories it writes in.

use std::sync::Arc;

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use sqlx::PgConnection;

use crate::service::Service;

/// Plants a deleted user's tombstone. `Genesis`: a lost deletion leaks the user's rows for good.
pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "review.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// Plants an unregistered repository's tombstone and marks a re-registered one to clear.
/// `Genesis`: a lost unregister leaks the repository's rows for good.
pub(crate) const REPOSITORY_CHANGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "review.repository-changed.v1",
    start: bus::StartPosition::Genesis,
};

/// The sweep, on its own subscription so a paused sweep never stalls a tombstone.
pub(crate) const PURGE_SWEEP_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "review.purge-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

/// The merge requests one fire deletes, each repository a user sweep clears handles in counting
/// one too; a tombstone that deletes none still counts one.
pub(crate) const MRS_PER_FIRE: i64 = 64;

pub(crate) fn on_user_deleted<'a>(
    svc: Arc<Service>,
    mut delivery: Delivery<'a>,
    e: accountsevents::UserDeleted,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        svc.store
            .plant_purged_user_tx(conn, &e.user_id)
            .await
            .map_err(BusError::transport)
    })
}

pub(crate) fn on_repository_changed<'a>(
    svc: Arc<Service>,
    mut delivery: Delivery<'a>,
    e: lorehubevents::RepositoryChanged,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        let planted = match e.change.as_str() {
            lorehubevents::CHANGE_UNREGISTERED => svc.store.plant_purged_repository_tx(conn, &e.repository).await,
            lorehubevents::CHANGE_REGISTERED => svc.store.clear_after_sweep_tx(conn, &e.repository).await,
            // `renamed`, and any change added later, touches no tombstone.
            _ => Ok(()),
        };
        planted.map_err(BusError::transport)
    })
}

pub(crate) fn on_fired<'a>(
    svc: Arc<Service>,
    mut delivery: Delivery<'a>,
    e: schedulerevents::Fired,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        if e.name != schedulerevents::schedule_names::USER_PURGE {
            return Ok(());
        }
        let conn = delivery.tx.downcast::<PgConnection>()?;
        svc.sweep_purged(conn, MRS_PER_FIRE)
            .await
            .map(|_| ())
            .map_err(BusError::transport)
    })
}

impl Service {
    /// Drains repository tombstones, then user tombstones, on the delivery connection, so every
    /// delete commits with the checkpoint; stops once `per_fire` is spent and answers what it spent.
    /// It takes the locks of the users it may sweep before any repository lock, as every write
    /// does, and a user's repositories in one sorted set before writing any row of theirs; a write
    /// holds at most one repository lock, so no write waits in a cycle with the sweep.
    pub(crate) async fn sweep_purged(&self, conn: &mut PgConnection, per_fire: i64) -> Result<i64, sqlx::Error> {
        let users = self.store.pending_purged_users_tx(&mut *conn, per_fire).await?;
        let ids: Vec<&str> = users.iter().map(String::as_str).collect();
        self.store.lock_users_tx(&mut *conn, &ids).await?;
        let mut left = per_fire;
        for repository in self.store.pending_purged_repositories_tx(&mut *conn, left).await? {
            if left == 0 {
                return Ok(per_fire);
            }
            self.store.lock_repository_tx(&mut *conn, &repository).await?;
            let deleted = self.store.sweep_repository_tx(&mut *conn, &repository, left).await?;
            left -= deleted.max(1);
        }
        for user_id in &users {
            if left == 0 {
                break;
            }
            let authored = self.store.authored_tx(&mut *conn, user_id, left + 1).await?;
            let batch = &authored[..authored.len().min(left as usize)];
            let room = left - batch.len() as i64;
            let handles = if authored.len() > batch.len() {
                Vec::new()
            } else {
                self.store.handle_repositories_tx(&mut *conn, user_id, room + 1).await?
            };
            let cleared = &handles[..handles.len().min(room as usize)];
            let mut repositories: Vec<&str> = batch
                .iter()
                .map(|(_, repository)| repository.as_str())
                .chain(cleared.iter().map(String::as_str))
                .collect();
            repositories.sort_unstable();
            repositories.dedup();
            for repository in repositories {
                self.store.lock_repository_tx(&mut *conn, repository).await?;
            }
            let ids: Vec<String> = batch.iter().map(|(id, _)| id.clone()).collect();
            let deleted = self.store.delete_merge_requests_tx(&mut *conn, &ids).await?;
            self.store.clear_handles_tx(&mut *conn, user_id, cleared).await?;
            if authored.len() > batch.len() || handles.len() > cleared.len() {
                return Ok(per_fire);
            }
            self.store.finish_purged_user_tx(&mut *conn, user_id).await?;
            left -= (deleted + cleared.len() as i64).max(1);
        }
        Ok(per_fire - left)
    }
}
