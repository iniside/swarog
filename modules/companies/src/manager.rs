//! What a manager changes: the role, the name and the limit of the others, and who leaves. The operator does the same
//! with no manager in `by`. The functions of `schema` check the caller under the locks, so nothing is asked before.

use companiesapi::{
    CompanyRole, OrderLimit, LIMIT_ONLY_FOR_BUYER, MAX_ORDER_LIMIT, MAX_PERSON_NAME_BYTES, NOT_A_MANAGER, NO_PERSON,
    OWN_PERSON,
};
use opsapi::{Error, Identity};

use crate::operator::optional;
use crate::people::no_company;
use crate::service::{internal, uuid_key, Service};

fn role_text(role: CompanyRole) -> &'static str {
    match role {
        CompanyRole::Manager => "manager",
        CompanyRole::Buyer => "buyer",
        CompanyRole::Accountant => "accountant",
    }
}

/// The name as it is stored; an empty one is none.
pub(crate) fn check_name(name: &str) -> Result<String, Error> {
    Ok(optional("name", name, MAX_PERSON_NAME_BYTES)?)
}

pub(crate) fn check_limit(limit: &OrderLimit) -> Result<(), Error> {
    if !(1..=MAX_ORDER_LIMIT).contains(&limit.amount) {
        return Err(Error::invalid(format!("limit.amount must be 1..={MAX_ORDER_LIMIT}")));
    }
    if limit.currency.len() != 3 || !limit.currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(Error::invalid("limit.currency must be three uppercase letters"));
    }
    Ok(())
}

pub(crate) fn caller(identity: &Identity) -> Result<&str, Error> {
    identity
        .user_id()
        .ok_or_else(|| Error::invalid("a change of the people needs the caller's identity"))
}

fn keys(company_id: &str, user_id: &str) -> Result<(String, String), Error> {
    let company = uuid_key(company_id).ok_or_else(no_company)?;
    Ok((company, uuid_key(user_id).ok_or_else(no_person)?))
}

fn no_person() -> Error {
    Error::not_found(format!("{NO_PERSON}: nobody with this id is in the company"))
}

impl Service {
    /// `None` leaves the role or the name as it is, and an empty name takes it away.
    pub(crate) async fn set_person(
        &self,
        company_id: &str,
        user_id: &str,
        role: Option<CompanyRole>,
        name: Option<&str>,
        by: Option<&str>,
    ) -> Result<(), Error> {
        let name = name.map(check_name).transpose()?;
        let (company, user) = keys(company_id, user_id)?;
        let outcome: String = sqlx::query_scalar("SELECT companies.set_person($1, $2, $3, $4, $5)")
            .bind(&company)
            .bind(user)
            .bind(role.map(role_text))
            .bind(name)
            .bind(by)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        self.told(&outcome, &company, by).await
    }

    /// `None` takes the limit away.
    pub(crate) async fn set_limit(
        &self,
        company_id: &str,
        user_id: &str,
        limit: Option<&OrderLimit>,
        by: Option<&str>,
    ) -> Result<(), Error> {
        limit.map(check_limit).transpose()?;
        let (company, user) = keys(company_id, user_id)?;
        let outcome: String = sqlx::query_scalar("SELECT companies.set_limit($1, $2, $3, $4, $5)")
            .bind(&company)
            .bind(user)
            .bind(limit.map(|limit| limit.amount))
            .bind(limit.map(|limit| limit.currency.as_str()))
            .bind(by)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        self.told(&outcome, &company, by).await
    }

    pub(crate) async fn take_out(&self, company_id: &str, user_id: &str, by: Option<&str>) -> Result<(), Error> {
        let (company, user) = keys(company_id, user_id)?;
        let outcome: String = sqlx::query_scalar("SELECT companies.remove_person($1, $2, $3)")
            .bind(&company)
            .bind(user)
            .bind(by)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        self.told(&outcome, &company, by).await
    }

    /// What the outcome of a change is to the caller.
    async fn told(&self, outcome: &str, company: &str, by: Option<&str>) -> Result<(), Error> {
        match outcome {
            "changed" | "same" | "removed" => Ok(()),
            "no person" => Err(no_person()),
            "self" => Err(Error::forbidden(format!(
                "{OWN_PERSON}: nobody changes or removes themselves"
            ))),
            "not buyer" => Err(Error::conflict(format!(
                "{LIMIT_ONLY_FOR_BUYER}: only a buyer has a limit"
            ))),
            // Somebody outside the company is not told that it exists.
            "not manager" => match self.find_role(by.unwrap_or_default(), company).await? {
                Some(_) => Err(Error::forbidden(format!(
                    "{NOT_A_MANAGER}: only a manager changes the people of the company"
                ))),
                None => Err(no_company()),
            },
            other => Err(internal(format!("a change of a person answered {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
