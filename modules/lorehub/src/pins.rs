//! The caller's pinned repositories (`lorehubapi::User::pin`, `unpin`, `pinned`) and their purge on
//! `user.deleted`.

use lorehubapi::{RepositoryPage, MAX_PINS};
use opsapi::Error;
use sqlx::PgConnection;

use crate::catalog::KIND;
use crate::service::{from_hex, holds, internal, Listed, Page, MALFORMED_ID, READ, UNKNOWN_REPOSITORY};
use crate::store::RepositoryId;
use crate::user::LorehubUser;
use authzapi::Principal;

pub(crate) use lorehubapi::reasons::PIN_LIMIT;

/// The durable purge subscription: a contract, renaming it abandons the checkpoint.
pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "lorehub.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

impl LorehubUser {
    pub(crate) async fn pin_for(&self, caller: Principal, repository: String) -> Result<(), Error> {
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        let held = self
            .query
            .actions(caller.clone(), KIND.to_string(), Some(repository))
            .await?;
        if !holds(&held, READ) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let mut answer = self.pin_row(&caller.id, &id, &[]).await?;
        if answer == "full" {
            let unreadable = self.unreadable_pins(&caller).await?;
            if !unreadable.is_empty() {
                answer = self.pin_row(&caller.id, &id, &unreadable).await?;
            }
        }
        match answer.as_str() {
            "pinned" => Ok(()),
            "full" => Err(Error::invalid(PIN_LIMIT)),
            _ => Err(Error::not_found(UNKNOWN_REPOSITORY)),
        }
    }

    pub(crate) async fn unpin_for(&self, caller: Principal, repository: String) -> Result<(), Error> {
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        sqlx::query("DELETE FROM lorehub.pinned_repositories WHERE user_id = $1 AND repository = $2")
            .bind(&caller.id)
            .bind(&id[..])
            .execute(&self.store.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    pub(crate) async fn pinned_for(&self, caller: Principal) -> Result<RepositoryPage, Error> {
        let pins = self.pins(&caller.id).await?;
        if pins.is_empty() {
            return Ok(RepositoryPage::default());
        }
        let readable = self.readable_repositories(&caller).await?;
        let repositories = pins
            .into_iter()
            .filter(|id| readable.as_ref().is_none_or(|ids| ids.contains(id)))
            .map(|id| Listed {
                id,
                permissions: Vec::new(),
            })
            .collect();
        self.rows(Page {
            repositories,
            next: None,
        })
        .await
    }

    async fn pin_row(&self, user: &str, id: &RepositoryId, unreadable: &[RepositoryId]) -> Result<String, Error> {
        let unreadable: Vec<Vec<u8>> = unreadable.iter().map(|id| id.to_vec()).collect();
        sqlx::query_scalar("SELECT lorehub.pin($1, $2, $3, $4)")
            .bind(user)
            .bind(&id[..])
            .bind(MAX_PINS as i32)
            .bind(unreadable)
            .fetch_one(&self.store.pool)
            .await
            .map_err(internal)
    }

    /// `user`'s pins on granted repositories, newest first.
    async fn pins(&self, user: &str) -> Result<Vec<RepositoryId>, Error> {
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT p.repository FROM lorehub.pinned_repositories p
               JOIN lorehub.repositories r ON r.id = p.repository AND r.granted
              WHERE p.user_id = $1 ORDER BY p.pinned_at DESC, p.repository LIMIT $2",
        )
        .bind(user)
        .bind(MAX_PINS as i64)
        .fetch_all(&self.store.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().filter_map(|id| id.try_into().ok()).collect())
    }

    async fn unreadable_pins(&self, caller: &Principal) -> Result<Vec<RepositoryId>, Error> {
        let Some(readable) = self.readable_repositories(caller).await? else {
            return Ok(Vec::new());
        };
        let rows: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT repository FROM lorehub.pinned_repositories WHERE user_id = $1")
                .bind(&caller.id)
                .fetch_all(&self.store.pool)
                .await
                .map_err(internal)?;
        Ok(rows
            .into_iter()
            .filter_map(|id| RepositoryId::try_from(id).ok())
            .filter(|id| !readable.contains(id))
            .collect())
    }
}

/// Deletes `user`'s pins, stars and watches and plants its tombstone on the delivery connection.
pub(crate) async fn purge_user_tx(conn: &mut PgConnection, user: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT lorehub.purge_pins($1)")
        .bind(user)
        .execute(conn)
        .await?;
    Ok(())
}
