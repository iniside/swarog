//! `companiesapi` — the companies module's pure, transport-free capability contract: the companies a
//! customer may buy for and the people of a company. The edge glue lives in `companiesrpc`.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Byte cap on `Company::name`.
pub const MAX_COMPANY_NAME_BYTES: usize = 300;
/// Byte cap on `CompanyAddress::line1` and `CompanyAddress::line2`.
pub const MAX_COMPANY_LINE_BYTES: usize = 200;
/// Byte cap on `CompanyAddress::postal_code`.
pub const MAX_COMPANY_POSTAL_CODE_BYTES: usize = 20;
/// Byte cap on `CompanyAddress::city`.
pub const MAX_COMPANY_CITY_BYTES: usize = 100;

/// Byte cap on `Person::name`.
pub const MAX_PERSON_NAME_BYTES: usize = 200;
/// Byte cap on the address an invitation goes to.
pub const MAX_INVITED_EMAIL_BYTES: usize = 320;
/// Largest `OrderLimit::amount`.
pub const MAX_ORDER_LIMIT: i64 = 1_000_000_000_000;

/// The fixed words that start the message of a refused change of the people of a company.
///
/// The caller is in the company and no manager of it. The status is `Status::Forbidden`.
pub const NOT_A_MANAGER: &str = "not_a_manager";
/// The caller named themselves. The status is `Status::Forbidden`.
pub const OWN_PERSON: &str = "own_person";
/// The company has no such person, or not any more. The status is `Status::NotFound`.
pub const NO_PERSON: &str = "no_person";
/// The person is a manager or an accountant now. The status is `Status::Conflict`.
pub const LIMIT_ONLY_FOR_BUYER: &str = "limit_only_for_buyer";

/// The company has no such open invitation, or not any more. The status is `Status::NotFound`.
pub const NO_INVITATION: &str = "no_invitation";
/// The company has `MAX_PEOPLE_PER_COMPANY` people and open invitations. The status is `Status::Conflict`.
pub const COMPANY_FULL: &str = "company_full";
/// The company made as many invitations as it may in a day. The status is `Status::Conflict`.
pub const TOO_MANY_INVITATIONS: &str = "too_many_invitations";
/// The installation mailed as many invitations as it may in an hour; try again later. The status is `Status::Conflict`.
pub const INVITATION_MAILS_SPENT: &str = "invitation_mails_spent";
/// The installation does not know the address of its shop, so nobody can be invited. The status is `Status::Conflict`.
pub const INVITATIONS_OFF: &str = "invitations_off";

/// The account that accepts has no contact email, or has not verified it. The status is `Status::Forbidden`.
pub const EMAIL_NOT_VERIFIED: &str = "email_not_verified";
/// The verified contact email of the account that accepts is not the invited one. The status is `Status::Forbidden`.
pub const OTHER_EMAIL_INVITED: &str = "other_email_invited";
/// The account that accepts is in `MAX_COMPANIES_PER_BUYER` companies. The status is `Status::Conflict`.
pub const TOO_MANY_COMPANIES: &str = "too_many_companies";

/// How many companies one account may be in, in all roles together, those that are off included.
pub const MAX_COMPANIES_PER_BUYER: i64 = 50;
/// How many people and open invitations one company may have together.
pub const MAX_PEOPLE_PER_COMPANY: i64 = 200;

/// The seat of a company. `line2` may be empty; `country` is an ISO 3166-1 alpha-2 code in uppercase.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyAddress {
    pub line1: String,
    pub line2: String,
    pub postal_code: String,
    pub city: String,
    pub country: String,
}

/// The most a buyer may spend on one order for a company: the net total with the delivery, `1..=MAX_ORDER_LIMIT` in
/// minor units of `currency` (ISO 4217, uppercase). An order in another currency is over it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLimit {
    pub amount: i64,
    pub currency: String,
}

/// A company as it is now. `id` never changes; `tax_number` is its Polish VAT number (NIP), ten digits
/// without separators, and belongs to one company.
///
/// `order_limit` is that of the user [`CompanyDirectory::company_for_buyer`] was asked about, `None` when they have
/// none. No other answer fills it: there `None` says nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Company {
    pub id: String,
    pub name: String,
    pub tax_number: String,
    pub address: CompanyAddress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_limit: Option<OrderLimit>,
}

/// The companies the caller may buy for, by name, at most `MAX_COMPANIES_PER_BUYER`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyCompanies {
    pub items: Vec<Company>,
}

/// A company found by its number. Nobody may buy for one that is not `active`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundCompany {
    pub company: Company,
    pub active: bool,
}

/// Maximum number of ids one [`CompanyDirectory::company_names`] call may carry.
pub const MAX_COMPANY_IDS: usize = 100;

/// The name and the VAT number of a company as they are now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyName {
    pub id: String,
    pub name: String,
    pub tax_number: String,
}

/// What a person is in a company; one role per person and company.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanyRole {
    /// Buys for the company and changes its people.
    Manager,
    Buyer,
    /// Sees the company and may not buy for it.
    Accountant,
}

/// A company the caller is in, as what, and the limit they have there; only a buyer has one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Membership {
    pub company: Company,
    pub role: CompanyRole,
    #[serde(default)]
    pub order_limit: Option<OrderLimit>,
}

/// The companies the caller is in, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memberships {
    pub items: Vec<Membership>,
}

/// Somebody in a company. `name` is the one they were given inside the company, `display_name` the one of their
/// account; each is `None` when there is none, and `display_name` also when it holds an email address. `since` is RFC 3339 in UTC.
/// Only a buyer has an `order_limit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub user_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    pub role: CompanyRole,
    pub since: String,
    #[serde(default)]
    pub order_limit: Option<OrderLimit>,
}

/// The people of a company, those who are in it longest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyPeople {
    pub items: Vec<Person>,
}

/// The language of a mail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailLanguage {
    #[default]
    En,
    Pl,
}

/// An open invitation: nobody accepted or withdrew it and it has not run out. `invited_by` is the user id of the
/// manager who sent it last; it lets nobody in once they are no manager. The times are RFC 3339 in UTC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitation {
    pub id: String,
    pub name: String,
    pub email: String,
    pub role: CompanyRole,
    #[serde(default)]
    pub order_limit: Option<OrderLimit>,
    pub invited_by: String,
    pub invited_at: String,
    pub expires_at: String,
}

/// The open invitations of a company, the oldest first. Without `can_invite` this installation makes none
/// ([`INVITATIONS_OFF`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyInvitations {
    pub items: Vec<Invitation>,
    pub can_invite: bool,
}

/// What an open invitation is for, as anybody with its token sees it. `expires_at` is RFC 3339 in UTC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedInvitation {
    pub company_name: String,
    pub role: CompanyRole,
    pub expires_at: String,
}

/// The company the caller is in now, and as what. Without `joined` they were in it before and kept their role.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedInvitation {
    pub company_id: String,
    pub company_name: String,
    pub role: CompanyRole,
    pub joined: bool,
}

/// What a signed-in customer reads of the companies they are in, and what a manager changes there.
///
/// A change is refused alike in every call that makes one: `Status::NotFound` for a company the caller is not in, one
/// that is switched off and one that does not exist, and the words from [`NOT_A_MANAGER`] to [`INVITATIONS_OFF`].
/// Whether the caller is a manager is decided with the change, so one who stopped being it changes nothing.
#[rpc(prefix = "companies")]
#[async_trait]
pub trait Buyer: Send + Sync {
    /// The companies the caller may buy for now; one that is switched off is left out. Empty for a caller
    /// who buys for none.
    #[http(verb = "GET", path = "/companies/mine", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_companies(&self, identity: Identity) -> Result<MyCompanies, Error>;

    /// Every company the caller is in now with their role, the ones they may not buy for included; one that is
    /// switched off is left out.
    #[http(verb = "GET", path = "/companies/memberships", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_memberships(&self, identity: Identity) -> Result<Memberships, Error>;

    /// The people of a company, for its managers and accountants. A buyer of it is `Status::Forbidden`. A company the
    /// caller is not in, one that is switched off and one that does not exist are `Status::NotFound`, all alike.
    #[http(
        verb = "GET",
        path = "/companies/{id}/people",
        auth = "user",
        success = 200,
        path_args(company_id = "id")
    )]
    #[retry_safe]
    async fn company_people(&self, identity: Identity, company_id: String) -> Result<CompanyPeople, Error>;

    /// Gives the person this role; they keep their name and since when they belong. Somebody who becomes a manager or
    /// an accountant loses their limit. A missing `role` is `Status::Invalid`.
    #[http(
        verb = "PUT",
        path = "/companies/{id}/people/{user_id}/role",
        auth = "user",
        success = 204,
        path_args(company_id = "id", user_id = "user_id")
    )]
    async fn set_person_role(
        &self,
        identity: Identity,
        company_id: String,
        user_id: String,
        role: Option<CompanyRole>,
    ) -> Result<(), Error>;

    /// Gives the person this name inside the company; an empty one takes it away. A missing one, one over
    /// `MAX_PERSON_NAME_BYTES` and one with control or invisible characters are `Status::Invalid`.
    #[http(
        verb = "PUT",
        path = "/companies/{id}/people/{user_id}/name",
        auth = "user",
        success = 204,
        path_args(company_id = "id", user_id = "user_id")
    )]
    async fn set_person_name(
        &self,
        identity: Identity,
        company_id: String,
        user_id: String,
        name: Option<String>,
    ) -> Result<(), Error>;

    /// Sets the limit of a buyer. One that breaks the rules on [`OrderLimit`] is `Status::Invalid`, a missing one too.
    #[http(
        verb = "PUT",
        path = "/companies/{id}/people/{user_id}/limit",
        auth = "user",
        success = 204,
        path_args(company_id = "id", user_id = "user_id")
    )]
    async fn set_person_limit(
        &self,
        identity: Identity,
        company_id: String,
        user_id: String,
        limit: OrderLimit,
    ) -> Result<(), Error>;

    /// Takes the limit of a buyer away; `Ok` also when they have none.
    #[http(
        verb = "DELETE",
        path = "/companies/{id}/people/{user_id}/limit",
        auth = "user",
        success = 204,
        path_args(company_id = "id", user_id = "user_id")
    )]
    async fn clear_person_limit(&self, identity: Identity, company_id: String, user_id: String) -> Result<(), Error>;

    /// Removes the person from the company, whatever their role.
    #[http(
        verb = "DELETE",
        path = "/companies/{id}/people/{user_id}",
        auth = "user",
        success = 204,
        path_args(company_id = "id", user_id = "user_id")
    )]
    async fn remove_person(&self, identity: Identity, company_id: String, user_id: String) -> Result<(), Error>;

    /// The open invitations of a company, for its managers.
    #[http(
        verb = "GET",
        path = "/companies/{id}/invitations",
        auth = "user",
        success = 200,
        path_args(company_id = "id")
    )]
    #[retry_safe]
    async fn company_invitations(&self, identity: Identity, company_id: String) -> Result<CompanyInvitations, Error>;

    /// Invites somebody by email and mails them a link, valid for 7 days and once, in `language`, English without one.
    /// An open invitation to the same address is replaced and keeps its id.
    ///
    /// The answer is the same whether the address has an account, is in the company already, or was sent so many
    /// invitations today, by any company, that this one is not mailed.
    ///
    /// A missing `name`, `email` or `role`, a name by the rules of [`Buyer::set_person_name`], a text that is no email
    /// address and an `order_limit` for somebody who is no buyer are `Status::Invalid`.
    #[http(
        verb = "POST",
        path = "/companies/{id}/invitations",
        auth = "user",
        success = 201,
        path_args(company_id = "id")
    )]
    #[allow(clippy::too_many_arguments)]
    async fn invite_person(
        &self,
        identity: Identity,
        company_id: String,
        name: Option<String>,
        email: Option<String>,
        role: Option<CompanyRole>,
        order_limit: Option<OrderLimit>,
        language: Option<MailLanguage>,
    ) -> Result<Invitation, Error>;

    /// Ends an open invitation; its link lets nobody in from then on.
    #[http(
        verb = "DELETE",
        path = "/companies/{id}/invitations/{invitation_id}",
        auth = "user",
        success = 204,
        path_args(company_id = "id", invitation_id = "invitation_id")
    )]
    async fn withdraw_invitation(
        &self,
        identity: Identity,
        company_id: String,
        invitation_id: String,
    ) -> Result<(), Error>;

    /// What the invitation with this `token` is for, before its reader signs in. It names neither the invited address
    /// nor the invited person.
    ///
    /// `Status::NotFound` with [`NO_INVITATION`] for one that was used, replaced or withdrawn or ran out, one whose
    /// sender is no manager any more, one of a company that is switched off and an unknown token, all alike.
    #[http(verb = "POST", path = "/companies/invitations/look", auth = "none", success = 200)]
    #[retry_safe]
    async fn look_at_invitation(&self, token: String) -> Result<OfferedInvitation, Error>;

    /// Lets the caller in with the role, the name and the limit of the invitation, which ends. Somebody who is in the
    /// company already keeps what they have there, and the invitation ends too. The account that used an invitation and
    /// is still in the company gets the same answer again, without `joined`.
    ///
    /// Refused as [`Buyer::look_at_invitation`], and with [`EMAIL_NOT_VERIFIED`], [`OTHER_EMAIL_INVITED`],
    /// [`TOO_MANY_COMPANIES`] and [`COMPANY_FULL`]; the invitation then stays open. `Status::Unavailable` when
    /// nothing says which email the caller has: nothing changed, ask again.
    #[http(verb = "POST", path = "/companies/invitations/accept", auth = "user", success = 200)]
    async fn accept_invitation(&self, identity: Identity, token: String) -> Result<AcceptedInvitation, Error>;
}

/// The companies, for another module. WIRE-ONLY on purpose: no `#[http]`, so nobody can look companies up
/// through the front door.
///
/// "No" is always `Ok(None)`. Every error is no answer, `Status::NotFound` included: a peer that does not
/// know the method gives it.
#[rpc(prefix = "companies")]
#[async_trait]
pub trait CompanyDirectory: Send + Sync {
    /// The company, when `user_id` may buy for it now. `Ok(None)` for one they may not buy for, one that is
    /// switched off and one that does not exist, all alike.
    #[retry_safe]
    async fn company_for_buyer(&self, user_id: String, company_id: String) -> Result<Option<Company>, Error>;

    /// The company with this VAT number, switched off or not. Spaces and dashes in the number do not count.
    /// `Ok(None)` when no company has it, and for a text that is no VAT number.
    #[retry_safe]
    async fn company_by_number(&self, tax_number: String) -> Result<Option<FoundCompany>, Error>;

    /// The names and numbers of the companies with these ids, those that are off included, in one lookup. An id of
    /// no company is left out and the order does not follow `company_ids`. More than [`MAX_COMPANY_IDS`] ids is
    /// `Invalid`.
    #[retry_safe]
    async fn company_names(&self, company_ids: Vec<String>) -> Result<Vec<CompanyName>, Error>;

    /// What `user_id` is in the company now. `Ok(None)` for somebody who is not in it, a company that is switched
    /// off and one that does not exist, all alike.
    #[retry_safe]
    async fn company_role(&self, user_id: String, company_id: String) -> Result<Option<CompanyRole>, Error>;
}

#[cfg(test)]
mod tests;
