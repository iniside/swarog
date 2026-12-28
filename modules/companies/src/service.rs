use std::sync::{Arc, OnceLock};

use accountsapi::{Contacts, Directory};
use async_trait::async_trait;
use bus::Bus;
use companiesapi::{
    AcceptedInvitation, Buyer, Company, CompanyDirectory, CompanyInvitations, CompanyName, CompanyPeople, CompanyRole,
    FoundCompany, Invitation, MailLanguage, Memberships, MyCompanies, OfferedInvitation, OrderLimit,
};
use opsapi::{Error, Identity};
use sqlx::PgPool;

use crate::invitations::Asked;
use crate::invite_mail::{Inviting, DEFAULT_MAILS_PER_HOUR};
use crate::manager::caller;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) accounts: OnceLock<Arc<dyn Directory>>,
    pub(crate) contacts: OnceLock<Arc<dyn Contacts>>,
    pub(crate) bus: OnceLock<Arc<Bus>>,
    /// Its `shop` is also the one the mails about requests for approval link to.
    pub(crate) inviting: Inviting,
    pub(crate) approval_mails_per_hour: i32,
}

impl Service {
    pub(crate) fn new(pool: PgPool) -> Service {
        Service {
            pool,
            accounts: OnceLock::new(),
            contacts: OnceLock::new(),
            bus: OnceLock::new(),
            inviting: Inviting::default(),
            approval_mails_per_hour: DEFAULT_MAILS_PER_HOUR,
        }
    }

    pub(crate) fn accounts(&self) -> Result<&Arc<dyn Directory>, Error> {
        self.accounts
            .get()
            .ok_or_else(|| Error::internal("companies: the directory of accounts is not wired"))
    }

    pub(crate) fn contacts(&self) -> Result<&Arc<dyn Contacts>, Error> {
        self.contacts
            .get()
            .ok_or_else(|| Error::internal("companies: the contacts of accounts are not wired"))
    }

    pub(crate) fn bus(&self) -> Result<&Arc<Bus>, Error> {
        self.bus
            .get()
            .ok_or_else(|| Error::internal("companies: the bus is not wired"))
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

    async fn set_person_role(
        &self,
        identity: Identity,
        company_id: String,
        user_id: String,
        role: Option<CompanyRole>,
    ) -> Result<(), Error> {
        let by = caller(&identity)?;
        let role = role.ok_or_else(|| Error::invalid("role is required"))?;
        self.set_person(&company_id, &user_id, Some(role), None, Some(by)).await
    }

    async fn set_person_name(
        &self,
        identity: Identity,
        company_id: String,
        user_id: String,
        name: Option<String>,
    ) -> Result<(), Error> {
        let by = caller(&identity)?;
        let name = name.ok_or_else(|| Error::invalid("name is required"))?;
        self.set_person(&company_id, &user_id, None, Some(&name), Some(by))
            .await
    }

    async fn set_person_limit(
        &self,
        identity: Identity,
        company_id: String,
        user_id: String,
        limit: OrderLimit,
    ) -> Result<(), Error> {
        let by = caller(&identity)?;
        self.set_limit(&company_id, &user_id, Some(&limit), Some(by)).await
    }

    async fn clear_person_limit(&self, identity: Identity, company_id: String, user_id: String) -> Result<(), Error> {
        self.set_limit(&company_id, &user_id, None, Some(caller(&identity)?))
            .await
    }

    async fn remove_person(&self, identity: Identity, company_id: String, user_id: String) -> Result<(), Error> {
        self.take_out(&company_id, &user_id, Some(caller(&identity)?)).await
    }

    async fn company_invitations(&self, identity: Identity, company_id: String) -> Result<CompanyInvitations, Error> {
        self.read_invitations(caller(&identity)?, &company_id).await
    }

    async fn invite_person(
        &self,
        identity: Identity,
        company_id: String,
        name: Option<String>,
        email: Option<String>,
        role: Option<CompanyRole>,
        order_limit: Option<OrderLimit>,
        language: Option<MailLanguage>,
    ) -> Result<Invitation, Error> {
        let asked = Asked {
            name,
            email,
            role,
            order_limit,
            language,
        };
        self.invite(caller(&identity)?, &company_id, asked).await
    }

    async fn withdraw_invitation(
        &self,
        identity: Identity,
        company_id: String,
        invitation_id: String,
    ) -> Result<(), Error> {
        self.withdraw(caller(&identity)?, &company_id, &invitation_id).await
    }

    async fn look_at_invitation(&self, token: String) -> Result<OfferedInvitation, Error> {
        self.look(&token).await
    }

    async fn accept_invitation(&self, identity: Identity, token: String) -> Result<AcceptedInvitation, Error> {
        self.accept(caller(&identity)?, &token).await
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
