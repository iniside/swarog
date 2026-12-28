//! `companiesapi` — the companies module's pure, transport-free capability contract: the companies a
//! customer may buy for. The edge glue lives in `companiesrpc`.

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

/// How many companies one account may buy for, those that are off included.
pub const MAX_COMPANIES_PER_BUYER: i64 = 50;

/// The seat of a company. `line2` may be empty; `country` is an ISO 3166-1 alpha-2 code in uppercase.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyAddress {
    pub line1: String,
    pub line2: String,
    pub postal_code: String,
    pub city: String,
    pub country: String,
}

/// A company as it is now. `id` never changes; `tax_number` is its Polish VAT number (NIP), ten digits
/// without separators, and belongs to one company.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Company {
    pub id: String,
    pub name: String,
    pub tax_number: String,
    pub address: CompanyAddress,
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

/// What a signed-in customer reads of the companies they buy for.
#[rpc(prefix = "companies")]
#[async_trait]
pub trait Buyer: Send + Sync {
    /// The companies the caller may buy for now; one that is switched off is left out. Empty for a caller
    /// who buys for none.
    #[http(verb = "GET", path = "/companies/mine", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_companies(&self, identity: Identity) -> Result<MyCompanies, Error>;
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
}

#[cfg(test)]
mod tests;
