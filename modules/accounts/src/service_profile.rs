use async_trait::async_trait;
use opsapi::{Error, Identity};

use crate::Service;

#[async_trait]
impl accountsapi::Profile for Service {
    async fn update_profile(
        &self,
        _identity: Identity,
        _profile_name: Option<String>,
        _show_profile_name: bool,
    ) -> Result<accountsapi::MeView, Error> {
        Err(Error::internal("not implemented yet"))
    }

    async fn list_sessions(
        &self,
        _identity: Identity,
    ) -> Result<Vec<accountsapi::SessionSummary>, Error> {
        Err(Error::internal("not implemented yet"))
    }

    async fn revoke_session(
        &self,
        _identity: Identity,
        _family_id: String,
    ) -> Result<accountsapi::RevokeResult, Error> {
        Err(Error::internal("not implemented yet"))
    }

    async fn create_pat(
        &self,
        _identity: Identity,
        _name: String,
        _access: String,
        _resource: Option<String>,
        _expires_in_days: u32,
    ) -> Result<accountsapi::CreatedPat, Error> {
        Err(Error::internal("not implemented yet"))
    }

    async fn list_pats(&self, _identity: Identity) -> Result<Vec<accountsapi::PatSummary>, Error> {
        Err(Error::internal("not implemented yet"))
    }

    async fn revoke_pat(
        &self,
        _identity: Identity,
        _pat_id: String,
    ) -> Result<accountsapi::RevokeResult, Error> {
        Err(Error::internal("not implemented yet"))
    }
}
