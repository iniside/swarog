use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use opsapi::{Error, Identity};
use rand::RngCore as _;
use sha2::{Digest as _, Sha256};

use crate::{account_suspended, internal, store, Service};

fn generate_pat_secret() -> (String, String, Vec<u8>) {
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let suffix = URL_SAFE_NO_PAD.encode(raw);
    let token = format!("{}{suffix}", accountsapi::PAT_PREFIX);
    let prefix = format!("{}{}", accountsapi::PAT_PREFIX, &suffix[..8]);
    let secret_hash = Sha256::digest(token.as_bytes()).to_vec();
    (token, prefix, secret_hash)
}

fn validate_pat_name(raw: &str) -> Result<String, Error> {
    if raw.chars().any(char::is_control) {
        return Err(Error::invalid("pat name cannot contain control characters"));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid("pat name is required"));
    }
    if trimmed.len() > accountsapi::MAX_PAT_NAME_BYTES {
        return Err(Error::invalid("pat name too long"));
    }
    Ok(trimmed.to_string())
}

fn validate_pat_access(access: &str) -> Result<(), Error> {
    if access != accountsapi::PAT_ACCESS_READ && access != accountsapi::PAT_ACCESS_WRITE {
        return Err(Error::invalid("invalid pat access scope"));
    }
    Ok(())
}

fn validate_pat_resource(resource: Option<String>) -> Result<Option<String>, Error> {
    let Some(raw) = resource else {
        return Ok(None);
    };
    if raw.chars().any(char::is_control) {
        return Err(Error::invalid("pat resource cannot contain control characters"));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid("pat resource cannot be empty"));
    }
    if trimmed.len() > accountsapi::MAX_PAT_RESOURCE_BYTES {
        return Err(Error::invalid("pat resource too long"));
    }
    Ok(Some(trimmed.to_string()))
}

/// The report right needs a token limited to one repository; a wildcard or no resource is refused.
fn validate_pat_report(report: bool, resource: Option<&str>) -> Result<(), Error> {
    if report && !resource.is_some_and(lorehubapi::is_repository_resource_id) {
        return Err(Error::invalid("a pat that reports must be limited to one repository"));
    }
    Ok(())
}

fn validate_pat_ttl(expires_in_days: u32) -> Result<i32, Error> {
    if !(accountsapi::MIN_PAT_TTL_DAYS..=accountsapi::MAX_PAT_TTL_DAYS).contains(&expires_in_days) {
        return Err(Error::invalid("invalid pat expiry"));
    }
    Ok(expires_in_days as i32)
}

impl Service {
    pub(crate) async fn create_pat_op(
        &self,
        identity: Identity,
        name: String,
        access: String,
        resource: Option<String>,
        expires_in_days: u32,
        report: bool,
    ) -> Result<accountsapi::CreatedPat, Error> {
        let pid = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        let name = validate_pat_name(&name)?;
        validate_pat_access(&access)?;
        let resource = validate_pat_resource(resource)?;
        validate_pat_report(report, resource.as_deref())?;
        let expires_in_days = validate_pat_ttl(expires_in_days)?;
        self.refuse_agent(pid).await?;
        let (token, prefix, secret_hash) = generate_pat_secret();
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        if !store::is_canonical_uuid(pid) || !self.store.lock_user_row_tx(&mut tx, pid).await.map_err(internal)? {
            return Err(Error::not_found("user not found"));
        }
        if self.store.suspended_tx(&mut tx, pid).await.map_err(internal)? {
            return Err(account_suspended());
        }
        let summary = self
            .store
            .create_pat_tx(
                &mut tx,
                store::NewPat {
                    user_id: pid,
                    name: &name,
                    prefix: &prefix,
                    secret_hash: &secret_hash,
                    scope_access: &access,
                    scope_resource: resource.as_deref(),
                    expires_in_days,
                    report,
                },
            )
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::conflict("personal access token limit reached"))?;
        tx.commit().await.map_err(internal)?;
        Ok(accountsapi::CreatedPat { token, summary })
    }

    pub(crate) async fn list_pats_op(&self, identity: Identity) -> Result<Vec<accountsapi::PatSummary>, Error> {
        let pid = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        self.store.list_pats(pid).await.map_err(internal)
    }

    pub(crate) async fn revoke_pat_op(
        &self,
        identity: Identity,
        pat_id: String,
    ) -> Result<accountsapi::RevokeResult, Error> {
        let pid = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        if !store::is_canonical_uuid(&pat_id) {
            return Err(Error::invalid("invalid pat id"));
        }
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        if !store::is_canonical_uuid(pid) || !self.store.key_share_user_tx(&mut tx, pid).await.map_err(internal)? {
            return Err(Error::not_found("user not found"));
        }
        if self.store.suspended_tx(&mut tx, pid).await.map_err(internal)? {
            return Err(account_suspended());
        }
        let revoked = self
            .store
            .revoke_own_pat_tx(&mut tx, pid, &pat_id)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(accountsapi::RevokeResult { revoked })
    }
}

#[async_trait::async_trait]
impl accountsapi::ReportTokens for Service {
    async fn check_report_token(&self, token: String, resource_id: String) -> Result<String, Error> {
        let refused = || Error::unauthorized(accountsapi::REPORT_TOKEN_REFUSED);
        if !token.starts_with(accountsapi::PAT_PREFIX)
            || token.len() > accountsapi::MAX_OPAQUE_TOKEN_BYTES
            || !lorehubapi::is_repository_resource_id(&resource_id)
        {
            return Err(refused());
        }
        let secret_hash = Sha256::digest(token.as_bytes());
        self.store
            .use_report_pat(secret_hash.as_slice(), &resource_id)
            .await
            .map_err(|e| {
                tracing::warn!(err = %e, "report token check could not reach the store");
                Error::unavailable("report token check unavailable")
            })?
            .ok_or_else(refused)
    }
}
