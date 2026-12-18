//! `lorehubapi::User::users` and `public_users`: the users a reader of a repository meets in its
//! history, by id, from one accounts lookup.

use std::collections::{BTreeSet, HashMap};

use accountsapi::UserSummary;
use authzapi::Principal;
use lorehubapi::reasons::{MALFORMED_USER, TOO_MANY_IDS};
use lorehubapi::{PublicUserHandles, UserProfile, UserProfiles, MAX_USER_IDS, MAX_USER_ID_BYTES};
use opsapi::Error;

use crate::locks::{anonymous, reads_granted};
use crate::service::{from_hex, MALFORMED_ID, UNKNOWN_REPOSITORY};
use crate::user::LorehubUser;

const _: () = assert!(MAX_USER_IDS <= accountsapi::MAX_LOOKUP_IDS);

impl LorehubUser {
    /// `lorehub.users`: the users found for the caller, a reader of `repository`.
    pub(crate) async fn repository_users(
        &self,
        caller: Principal,
        repository: String,
        ids: Vec<String>,
    ) -> Result<UserProfiles, Error> {
        let found = self.users_of(Some(caller), repository, &ids).await?;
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

    /// `lorehub.publicUsers`: as the anonymous client, one handle per id in the order sent.
    pub(crate) async fn public_repository_users(
        &self,
        repository: String,
        ids: Vec<String>,
    ) -> Result<PublicUserHandles, Error> {
        let caller = anonymous(self.public_client.as_ref());
        let found = self.users_of(caller, repository, &ids).await?;
        let handles: HashMap<String, String> = found.into_iter().map(|p| (p.user_id, p.handle)).collect();
        let handles = ids
            .iter()
            .map(|id| handles.get(id).cloned().unwrap_or_default())
            .collect();
        Ok(PublicUserHandles { handles })
    }

    /// Checks every field, then that `caller` reads the granted repository (else NotFound, as the
    /// other user ops), then asks accounts once for the distinct ids. The public entry answers
    /// handles only, because a public answer carries no user ids.
    async fn users_of(
        &self,
        caller: Option<Principal>,
        repository: String,
        ids: &[String],
    ) -> Result<Vec<UserSummary>, Error> {
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if ids.len() > MAX_USER_IDS {
            return Err(Error::invalid(TOO_MANY_IDS));
        }
        if ids.iter().any(|id| id.is_empty() || id.len() > MAX_USER_ID_BYTES) {
            return Err(Error::invalid(MALFORMED_USER));
        }
        if !reads_granted(&self.store, &*self.query, caller, &id, repository).await? {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let ids: Vec<String> = ids.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.users.users_by_id(ids).await
    }
}
