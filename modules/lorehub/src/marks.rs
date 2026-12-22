//! The caller's stars and watches (`lorehubapi::User::set_star`, `set_watch`, `marks`): one row per
//! user and repository, purged on `user.deleted` with the pins (`pins::purge_user_tx`).

use authzapi::Principal;
use lorehubapi::Marks;
use opsapi::Error;

use crate::catalog::KIND;
use crate::locks::anonymous;
use crate::service::{from_hex, holds, internal, MALFORMED_ID, READ, UNKNOWN_REPOSITORY};
use crate::user::LorehubUser;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Star,
    Watch,
}

impl LorehubUser {
    /// Whether `caller`, or the anonymous client, holds `read` on `repository`. It does not say the
    /// repository is registered: the statement after it does.
    async fn reads_or_public(&self, caller: &Principal, repository: &str) -> Result<bool, Error> {
        for principal in std::iter::once(caller.clone()).chain(anonymous(self.public_client.as_ref())) {
            let held = self
                .query
                .actions(principal, KIND.to_string(), Some(repository.to_string()))
                .await?;
            if holds(&held, READ) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) async fn set_mark(
        &self,
        caller: Principal,
        repository: String,
        mark: Mark,
        on: bool,
    ) -> Result<(), Error> {
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if !on {
            let delete = match mark {
                Mark::Star => "DELETE FROM lorehub.repository_stars WHERE repository = $1 AND user_id = $2",
                Mark::Watch => "DELETE FROM lorehub.repository_watches WHERE repository = $1 AND user_id = $2",
            };
            sqlx::query(delete)
                .bind(&id[..])
                .bind(&caller.id)
                .execute(&self.store.pool)
                .await
                .map_err(internal)?;
            return Ok(());
        }
        if !self.reads_or_public(&caller, &repository).await? {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let marked: bool = sqlx::query_scalar("SELECT lorehub.mark($1, $2, $3)")
            .bind(&caller.id)
            .bind(&id[..])
            .bind(mark == Mark::Watch)
            .fetch_one(&self.store.pool)
            .await
            .map_err(internal)?;
        if !marked {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        Ok(())
    }

    pub(crate) async fn marks_of(&self, caller: Principal, repository: String) -> Result<Marks, Error> {
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if !self.reads_or_public(&caller, &repository).await? {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let marks: Option<(bool, bool)> = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM lorehub.repository_stars WHERE repository = r.id AND user_id = $2),
                    EXISTS (SELECT 1 FROM lorehub.repository_watches WHERE repository = r.id AND user_id = $2)
               FROM lorehub.repositories r WHERE r.id = $1 AND r.granted",
        )
        .bind(&id[..])
        .bind(&caller.id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(internal)?;
        let (starred, watching) = marks.ok_or_else(|| Error::not_found(UNKNOWN_REPOSITORY))?;
        Ok(Marks { starred, watching })
    }
}
