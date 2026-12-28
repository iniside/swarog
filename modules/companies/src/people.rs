//! Who is in a company and as what: read by its people and by another module. `companies.people` decides it.

use accountsapi::MAX_LOOKUP_IDS;
use companiesapi::{CompanyPeople, CompanyRole, Membership, Memberships, Person};
use opsapi::{Error, Identity};

use crate::reads::{CompanyRow, LimitRow};
use crate::service::{internal, uuid_key, Service};

const MEMBERSHIPS_SQL: &str = "\
SELECT c.id, c.name, c.tax_number, c.line1, c.line2, c.postal_code, c.city, c.country, c.active, p.role, \
       l.amount AS limit_amount, l.currency AS limit_currency \
  FROM companies.people() p JOIN companies.companies c ON c.id = p.company_id \
  LEFT JOIN companies.limits() l ON l.company_id = p.company_id AND l.user_id = p.user_id \
 WHERE p.user_id = $1 AND c.active \
 ORDER BY c.name, c.id";

const PEOPLE_SQL: &str = "\
SELECT p.user_id, p.role, p.name, to_char(p.since AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS since, \
       l.amount AS limit_amount, l.currency AS limit_currency \
  FROM companies.people() p JOIN companies.companies c ON c.id = p.company_id \
  LEFT JOIN companies.limits() l ON l.company_id = p.company_id AND l.user_id = p.user_id \
 WHERE p.company_id = $1 AND c.active \
 ORDER BY p.since, p.user_id";

const ROLE_SQL: &str = "\
SELECT p.role FROM companies.people() p JOIN companies.companies c ON c.id = p.company_id \
 WHERE p.company_id = $1 AND p.user_id = $2 AND c.active";

#[derive(sqlx::FromRow)]
struct MembershipRow {
    #[sqlx(flatten)]
    company: CompanyRow,
    role: String,
    #[sqlx(flatten)]
    limit: LimitRow,
}

#[derive(sqlx::FromRow)]
struct PersonRow {
    user_id: String,
    role: String,
    name: Option<String>,
    since: String,
    #[sqlx(flatten)]
    limit: LimitRow,
}

pub(crate) fn role(text: &str) -> Result<CompanyRole, Error> {
    match text {
        "manager" => Ok(CompanyRole::Manager),
        "buyer" => Ok(CompanyRole::Buyer),
        "accountant" => Ok(CompanyRole::Accountant),
        other => Err(internal(format!("companies.people answered the role {other:?}"))),
    }
}

/// A company that is off, one that does not exist and one the caller is not in are told alike.
pub(crate) fn no_company() -> Error {
    Error::not_found("no such company")
}

impl Service {
    pub(crate) async fn read_memberships(&self, identity: &Identity) -> Result<Memberships, Error> {
        let user = identity
            .user_id()
            .ok_or_else(|| Error::invalid("my memberships needs the caller's identity"))?;
        let rows: Vec<MembershipRow> = sqlx::query_as(MEMBERSHIPS_SQL)
            .bind(user)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let items = rows.into_iter().map(|row| {
            Ok(Membership {
                role: role(&row.role)?,
                company: row.company.found().company,
                order_limit: row.limit.limit(),
            })
        });
        Ok(Memberships {
            items: items.collect::<Result<_, Error>>()?,
        })
    }

    pub(crate) async fn read_people(&self, identity: &Identity, company_id: &str) -> Result<CompanyPeople, Error> {
        let user = identity
            .user_id()
            .ok_or_else(|| Error::invalid("the people of a company need the caller's identity"))?;
        let company = uuid_key(company_id).ok_or_else(no_company)?;
        let rows: Vec<PersonRow> = sqlx::query_as(PEOPLE_SQL)
            .bind(company)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let caller = rows.iter().find(|row| row.user_id == user).ok_or_else(no_company)?;
        if role(&caller.role)? == CompanyRole::Buyer {
            return Err(Error::forbidden("a buyer does not see the people of the company"));
        }
        let mut items = rows
            .into_iter()
            .map(|row| {
                Ok(Person {
                    role: role(&row.role)?,
                    user_id: row.user_id,
                    name: row.name,
                    display_name: None,
                    since: row.since,
                    order_limit: row.limit.limit(),
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let accounts = self.accounts()?;
        for people in items.chunks_mut(MAX_LOOKUP_IDS) {
            let ids = people.iter().map(|person| person.user_id.clone()).collect();
            for summary in accounts.users_by_id(ids).await? {
                let person = people.iter_mut().find(|person| person.user_id == summary.user_id);
                // An account registered without a display name has its email address as one.
                if let Some(person) = person.filter(|_| !summary.display_name.contains('@')) {
                    person.display_name = Some(summary.display_name);
                }
            }
        }
        Ok(CompanyPeople { items })
    }

    pub(crate) async fn find_role(&self, user_id: &str, company_id: &str) -> Result<Option<CompanyRole>, Error> {
        let (Some(user), Some(company)) = (uuid_key(user_id), uuid_key(company_id)) else {
            return Ok(None);
        };
        let found: Option<String> = sqlx::query_scalar(ROLE_SQL)
            .bind(company)
            .bind(user)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        found.map(|text| role(&text)).transpose()
    }
}

#[cfg(test)]
#[path = "people_tests.rs"]
mod tests;
