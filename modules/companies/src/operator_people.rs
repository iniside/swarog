//! The people of a company as the operator sees and writes them. A change and a removal name what the operator was
//! shown, and are refused when that is no longer so.

use companiesapi::{CompanyRole, OrderLimit, LIMIT_ONLY_FOR_BUYER, MAX_COMPANIES_PER_BUYER, MAX_PEOPLE_PER_COMPANY};
use opsapi::Error;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::manager::{check_limit, check_name, keys, remove_person_on, role_text, set_limit_on, set_person_on};
use crate::operator::{one_page, PAGE_ROWS};
use crate::people::{no_company, role};
use crate::reads::LimitRow;
use crate::service::{internal, uuid_key, Service};

const PEOPLE_SQL: &str = "\
SELECT p.user_id, p.role, p.name, to_char(p.since AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS since, \
       l.amount AS limit_amount, l.currency AS limit_currency, \
       (p.role = 'manager' \
        AND (SELECT count(*) FROM companies.managers m WHERE m.company_id = p.company_id) = 1) AS only_manager \
  FROM companies.people() p \
  LEFT JOIN companies.limits() l ON l.company_id = p.company_id AND l.user_id = p.user_id \
 WHERE p.company_id = $1 AND ($2::text IS NULL OR p.user_id > $2) AND ($3::text IS NULL OR p.user_id = $3) \
 ORDER BY p.user_id LIMIT $4";

/// The refusal of a change or a removal whose operator was shown something else.
pub(crate) const CHANGED: &str = "the person changed in the meantime";

/// One person of a company. `since` is RFC 3339 in UTC.
#[derive(Debug, PartialEq)]
pub(crate) struct PersonRecord {
    pub(crate) user_id: String,
    pub(crate) role: CompanyRole,
    pub(crate) name: Option<String>,
    pub(crate) since: String,
    pub(crate) limit: Option<OrderLimit>,
    /// A manager, and the company has no other.
    pub(crate) only_manager: bool,
}

impl PersonRecord {
    /// What a change form shows of the person.
    pub(crate) fn shown(&self) -> String {
        let limit = self.limit.as_ref().map(|l| (l.amount, l.currency.as_str()));
        format!(
            "{}|{}|{limit:?}|{:?}",
            role_text(self.role),
            self.only_manager,
            self.name
        )
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    user_id: String,
    role: String,
    name: Option<String>,
    since: String,
    only_manager: bool,
    #[sqlx(flatten)]
    limit: LimitRow,
}

/// What the operator asks a person to be; an empty name and no limit take them away.
pub(crate) struct Wanted {
    pub(crate) role: CompanyRole,
    pub(crate) name: String,
    pub(crate) limit: Option<OrderLimit>,
}

fn no_account() -> Error {
    Error::not_found("no such account")
}

async fn read<'e>(
    db: impl sqlx::Executor<'e, Database = Postgres>,
    company: &str,
    after: Option<&str>,
    user: Option<&str>,
) -> Result<Vec<PersonRecord>, Error> {
    let rows: Vec<Row> = sqlx::query_as(PEOPLE_SQL)
        .bind(company)
        .bind(after)
        .bind(user)
        .bind(PAGE_ROWS + 1)
        .fetch_all(db)
        .await
        .map_err(internal)?;
    rows.into_iter()
        .map(|row| {
            Ok(PersonRecord {
                role: role(&row.role)?,
                user_id: row.user_id,
                name: row.name,
                since: row.since,
                limit: row.limit.limit(),
                only_manager: row.only_manager,
            })
        })
        .collect()
}

/// A transaction that holds the lock of the company and then of the account, and the person as they are under them.
async fn locked(
    pool: &PgPool,
    company: &str,
    user: &str,
) -> Result<(Transaction<'static, Postgres>, Option<PersonRecord>), Error> {
    let mut tx = pool.begin().await.map_err(internal)?;
    for (sql, key) in [
        ("SELECT companies.lock_company($1)", company),
        ("SELECT companies.lock_user($1)", user),
    ] {
        lock(&mut tx, sql, key).await?;
    }
    let person = read(&mut *tx, company, None, Some(user)).await?.pop();
    Ok((tx, person))
}

async fn lock(conn: &mut PgConnection, sql: &'static str, key: &str) -> Result<(), Error> {
    sqlx::query(sql).bind(key).execute(conn).await.map_err(internal)?;
    Ok(())
}

impl Service {
    /// At most `PAGE_ROWS` people of the company, by account id, those after the account `after`; true when more
    /// follow. A company that is off has its people too.
    pub(crate) async fn people_of(
        &self,
        company_id: &str,
        after: Option<&str>,
    ) -> Result<(Vec<PersonRecord>, bool), Error> {
        let company = uuid_key(company_id).ok_or_else(no_company)?;
        let after = after
            .map(|id| uuid_key(id).ok_or_else(|| Error::invalid("malformed cursor")))
            .transpose()?;
        Ok(one_page(read(&self.pool, &company, after.as_deref(), None).await?))
    }

    pub(crate) async fn person(&self, company_id: &str, user_id: &str) -> Result<Option<PersonRecord>, Error> {
        let (Some(company), Some(user)) = (uuid_key(company_id), uuid_key(user_id)) else {
            return Ok(None);
        };
        Ok(read(&self.pool, &company, None, Some(&user)).await?.pop())
    }

    /// Adds the account to the company; false when it is in the company already, which changes nothing. An account
    /// `accounts` does not know and one that was deleted are both `NotFound`. An account in
    /// `MAX_COMPANIES_PER_BUYER` companies and a company with `MAX_PEOPLE_PER_COMPANY` people and open invitations are
    /// `Conflict`, whose message is for the operator.
    pub(crate) async fn add_person(
        &self,
        company_id: &str,
        user_id: &str,
        role: CompanyRole,
        name: &str,
    ) -> Result<bool, Error> {
        let name = check_name(name)?;
        let company = uuid_key(company_id).ok_or_else(no_company)?;
        let user = uuid_key(user_id).ok_or_else(no_account)?;
        let known = self.accounts()?.users_by_id(vec![user.clone()]).await?;
        if !known.iter().any(|summary| summary.user_id == user) {
            return Err(no_account());
        }
        let outcome: String = sqlx::query_scalar("SELECT companies.admit_person($1, $2, $3, $4, $5, $6)")
            .bind(company)
            .bind(user)
            .bind(role_text(role))
            .bind(name)
            .bind(MAX_COMPANIES_PER_BUYER)
            .bind(MAX_PEOPLE_PER_COMPANY)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "added" => Ok(true),
            "there" => Ok(false),
            "purged" => Err(no_account()),
            "no company" => Err(no_company()),
            "account full" => Err(Error::conflict(format!(
                "an account is in at most {MAX_COMPANIES_PER_BUYER} companies"
            ))),
            "company full" => Err(Error::conflict(format!(
                "the company is full: its people and open invitations together may be at most \
                 {MAX_PEOPLE_PER_COMPANY}; an invitation keeps its place until it is used, withdrawn or runs out"
            ))),
            other => Err(internal(format!("admit_person answered {other:?}"))),
        }
    }

    /// Writes role, name and limit of a person the operator was shown as `seen` ([`PersonRecord::shown`]), all or
    /// none; `Conflict` with [`CHANGED`] when they are not so any more. A limit that was shown and stays goes with the
    /// role; another one for somebody who will be no buyer is refused.
    pub(crate) async fn revise_person(
        &self,
        company_id: &str,
        user_id: &str,
        seen: &str,
        wanted: Wanted,
    ) -> Result<(), Error> {
        let name = check_name(&wanted.name)?;
        wanted.limit.as_ref().map(check_limit).transpose()?;
        let (company, user) = keys(company_id, user_id)?;
        let (mut tx, now) = locked(&self.pool, &company, &user).await?;
        let Some(now) = now.filter(|now| now.shown() == seen) else {
            return Err(Error::conflict(CHANGED));
        };
        let buyer = wanted.role == CompanyRole::Buyer;
        if !buyer && wanted.limit.is_some() && wanted.limit != now.limit {
            return Err(Error::conflict(format!(
                "{LIMIT_ONLY_FOR_BUYER}: only a buyer has a limit"
            )));
        }
        let outcome = set_person_on(&mut tx, &company, &user, Some(wanted.role), Some(&name), None).await?;
        self.told(&outcome, &company, None).await?;
        if buyer {
            let outcome = set_limit_on(&mut tx, &company, &user, wanted.limit.as_ref(), None).await?;
            self.told(&outcome, &company, None).await?;
        }
        tx.commit().await.map_err(internal)
    }

    /// Takes out a person for whom `as_told` holds; false when they are not in the company, `Conflict` with
    /// [`CHANGED`] when they are otherwise than the operator was told.
    pub(crate) async fn remove_as_told(
        &self,
        company_id: &str,
        user_id: &str,
        as_told: impl FnOnce(&PersonRecord) -> bool,
    ) -> Result<bool, Error> {
        let (company, user) = keys(company_id, user_id)?;
        let (mut tx, now) = locked(&self.pool, &company, &user).await?;
        let Some(now) = now else {
            return Ok(false);
        };
        if !as_told(&now) {
            return Err(Error::conflict(CHANGED));
        }
        let outcome = remove_person_on(&mut tx, &company, &user, None).await?;
        self.told(&outcome, &company, None).await?;
        tx.commit().await.map_err(internal)?;
        Ok(true)
    }
}

#[cfg(test)]
impl Service {
    pub(crate) async fn add_buyer(&self, company_id: &str, user_id: &str) -> Result<bool, Error> {
        self.add_person(company_id, user_id, CompanyRole::Buyer, "").await
    }

    pub(crate) async fn remove_buyer(&self, company_id: &str, user_id: &str) -> Result<bool, Error> {
        self.remove_as_told(company_id, user_id, |_| true).await
    }
}
