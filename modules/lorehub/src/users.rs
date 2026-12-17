//! `lorehubapi::User::users`: the users a reader of a repository meets in its history, by id,
//! from one accounts lookup.

use std::collections::BTreeSet;

use authzapi::Principal;
use lorehubapi::reasons::{MALFORMED_USER, TOO_MANY_IDS};
use lorehubapi::{UserProfile, UserProfiles, MAX_USER_IDS, MAX_USER_ID_BYTES};
use opsapi::Error;

use crate::catalog::KIND;
use crate::service::{from_hex, holds, internal, MALFORMED_ID, READ, UNKNOWN_REPOSITORY};
use crate::user::LorehubUser;

const _: () = assert!(MAX_USER_IDS <= accountsapi::MAX_LOOKUP_IDS);

impl LorehubUser {
    /// `lorehub.users`: checks every field, then that the caller reads the granted repository (else
    /// NotFound, as the other user ops), then asks accounts once for the distinct ids.
    pub(crate) async fn repository_users(
        &self,
        caller: Principal,
        repository: String,
        ids: Vec<String>,
    ) -> Result<UserProfiles, Error> {
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if ids.len() > MAX_USER_IDS {
            return Err(Error::invalid(TOO_MANY_IDS));
        }
        if ids.iter().any(|id| id.is_empty() || id.len() > MAX_USER_ID_BYTES) {
            return Err(Error::invalid(MALFORMED_USER));
        }
        if !self
            .store
            .registration(&id)
            .await
            .map_err(internal)?
            .is_some_and(|r| r.granted)
        {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let held = self.query.actions(caller, KIND.to_string(), Some(repository)).await?;
        if !holds(&held, READ) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let ids: Vec<String> = ids.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
        if ids.is_empty() {
            return Ok(UserProfiles::default());
        }
        let found = self.users.users_by_id(ids).await?;
        let users = found
            .into_iter()
            .map(|p| UserProfile {
                id: p.user_id,
                handle: p.handle,
                display_name: p.display_name,
                profile_name: p.profile_name,
                show_profile_name: p.show_profile_name,
            })
            .collect();
        Ok(UserProfiles { users })
    }
}
