use async_trait::async_trait;
use opsapi::{Error, Identity};

use crate::{account_suspended, internal, store, Service};

fn validate_profile_name(profile_name: Option<String>) -> Result<Option<String>, Error> {
    let Some(raw) = profile_name else {
        return Ok(None);
    };
    if raw.chars().any(char::is_control) {
        return Err(Error::invalid("profile name cannot contain control characters"));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > accountsapi::MAX_PROFILE_NAME_BYTES {
        return Err(Error::invalid("profile name too long"));
    }
    Ok(Some(trimmed.to_string()))
}

#[async_trait]
impl accountsapi::Profile for Service {
    async fn update_profile(
        &self,
        identity: Identity,
        profile_name: Option<String>,
        show_profile_name: bool,
    ) -> Result<accountsapi::MeView, Error> {
        let pid = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        let profile_name = validate_profile_name(profile_name)?;
        self.refuse_agent(pid).await?;
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        if !store::is_canonical_uuid(pid)
            || !self
                .store
                .lock_user_row_tx(&mut tx, pid)
                .await
                .map_err(internal)?
        {
            return Err(Error::not_found("user not found"));
        }
        if self.store.suspended_tx(&mut tx, pid).await.map_err(internal)? {
            return Err(account_suspended());
        }
        let me = self
            .store
            .update_profile_tx(&mut tx, pid, profile_name.as_deref(), show_profile_name)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found("user not found"))?;
        tx.commit().await.map_err(internal)?;
        Ok(me)
    }

    async fn list_sessions(
        &self,
        identity: Identity,
    ) -> Result<Vec<accountsapi::SessionSummary>, Error> {
        let pid = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        self.store.list_sessions(pid).await.map_err(internal)
    }

    async fn revoke_session(
        &self,
        identity: Identity,
        family_id: String,
    ) -> Result<accountsapi::RevokeResult, Error> {
        let pid = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        if !store::is_canonical_uuid(&family_id) {
            return Err(Error::invalid("invalid session id"));
        }
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        if !store::is_canonical_uuid(pid)
            || !self
                .store
                .key_share_user_tx(&mut tx, pid)
                .await
                .map_err(internal)?
        {
            return Err(Error::not_found("user not found"));
        }
        if self.store.suspended_tx(&mut tx, pid).await.map_err(internal)? {
            return Err(account_suspended());
        }
        let revoked = self
            .store
            .kill_own_family_tx(&mut tx, pid, &family_id)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(accountsapi::RevokeResult { revoked })
    }

    async fn create_pat(
        &self,
        identity: Identity,
        name: String,
        access: String,
        resource: Option<String>,
        expires_in_days: u32,
    ) -> Result<accountsapi::CreatedPat, Error> {
        self.create_pat_op(identity, name, access, resource, expires_in_days)
            .await
    }

    async fn list_pats(&self, identity: Identity) -> Result<Vec<accountsapi::PatSummary>, Error> {
        self.list_pats_op(identity).await
    }

    async fn revoke_pat(
        &self,
        identity: Identity,
        pat_id: String,
    ) -> Result<accountsapi::RevokeResult, Error> {
        self.revoke_pat_op(identity, pat_id).await
    }
}
