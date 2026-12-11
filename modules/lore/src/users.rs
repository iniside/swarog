//! `loreapi::User::users`: the players a reader of a repository meets in its history, by id,
//! from one accounts lookup.

use std::collections::BTreeSet;

use authzapi::Principal;
use loreapi::reasons::{MALFORMED_USER, TOO_MANY_IDS};
use loreapi::{UserProfile, UserProfiles, MAX_USER_ID_BYTES, MAX_USER_IDS};
use opsapi::Error;

use crate::catalog::KIND;
use crate::player::LorePlayer;
use crate::service::{from_hex, holds, internal, MALFORMED_ID, READ, UNKNOWN_REPOSITORY};

const _: () = assert!(MAX_USER_IDS <= accountsapi::MAX_LOOKUP_IDS);

impl LorePlayer {
    /// `lore.users`: checks every field, then that the caller reads the granted repository (else
    /// NotFound, as the other player ops), then asks accounts once for the distinct ids.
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
        if !self.store.registration(&id).await.map_err(internal)?.is_some_and(|r| r.granted) {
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
        let found = self.players.users_by_id(ids).await?;
        let users = found
            .into_iter()
            .map(|p| UserProfile { id: p.user_id, handle: p.handle, display_name: p.display_name })
            .collect();
        Ok(UserProfiles { users })
    }
}
