use std::sync::{Arc, OnceLock};

use accountsapi::Directory;
use async_trait::async_trait;
use companiesapi::{
    Buyer, Company, CompanyDirectory, CompanyName, CompanyPeople, CompanyRole, FoundCompany, Memberships, MyCompanies,
};
use opsapi::{Error, Identity};
use sqlx::PgPool;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) accounts: OnceLock<Arc<dyn Directory>>,
}

impl Service {
    pub(crate) fn new(pool: PgPool) -> Service {
        Service {
            pool,
            accounts: OnceLock::new(),
        }
    }

    pub(crate) fn accounts(&self) -> Result<&Arc<dyn Directory>, Error> {
        self.accounts
            .get()
            .ok_or_else(|| Error::internal("companies: the directory of accounts is not wired"))
    }
}

#[async_trait]
impl Buyer for Service {
    async fn my_companies(&self, identity: Identity) -> Result<MyCompanies, Error> {
        self.read_my_companies(&identity).await
    }

    async fn my_memberships(&self, identity: Identity) -> Result<Memberships, Error> {
        self.read_memberships(&identity).await
    }

    async fn company_people(&self, identity: Identity, company_id: String) -> Result<CompanyPeople, Error> {
        self.read_people(&identity, &company_id).await
    }
}

#[async_trait]
impl CompanyDirectory for Service {
    async fn company_for_buyer(&self, user_id: String, company_id: String) -> Result<Option<Company>, Error> {
        self.find_for_buyer(&user_id, &company_id).await
    }

    async fn company_by_number(&self, tax_number: String) -> Result<Option<FoundCompany>, Error> {
        self.find_by_number(&tax_number).await
    }

    async fn company_names(&self, company_ids: Vec<String>) -> Result<Vec<CompanyName>, Error> {
        self.names_of(&company_ids).await
    }

    async fn company_role(&self, user_id: String, company_id: String) -> Result<Option<CompanyRole>, Error> {
        self.find_role(&user_id, &company_id).await
    }
}

/// The id of a company or an account as it is stored; `None` for one of another shape.
pub(crate) fn uuid_key(id: &str) -> Option<String> {
    let b = id.as_bytes();
    let uuid = b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        });
    uuid.then(|| id.to_ascii_lowercase())
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "companies: database error");
    Error::internal("companies: database error")
}
