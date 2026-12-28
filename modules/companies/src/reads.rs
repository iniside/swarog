//! What a customer and other modules read. A deleted account has no row in `buyers`, so no read asks for its
//! tombstone.

use companiesapi::{Company, CompanyAddress, CompanyName, FoundCompany, MyCompanies, OrderLimit, MAX_COMPANY_IDS};
use opsapi::{Error, Identity};

use crate::service::{internal, uuid_key, Service};
use crate::tax_number;

const MY_COMPANIES_SQL: &str = "\
SELECT c.id, c.name, c.tax_number, c.line1, c.line2, c.postal_code, c.city, c.country, c.active \
  FROM companies.buyers b JOIN companies.companies c ON c.id = b.company_id \
 WHERE b.user_id = $1 AND c.active \
 ORDER BY c.name, c.id";

const FOR_BUYER_SQL: &str = "\
SELECT c.id, c.name, c.tax_number, c.line1, c.line2, c.postal_code, c.city, c.country, c.active, \
       l.amount AS limit_amount, l.currency AS limit_currency \
  FROM companies.buyers b JOIN companies.companies c ON c.id = b.company_id \
  LEFT JOIN companies.limits() l ON l.company_id = b.company_id AND l.user_id = b.user_id \
 WHERE b.user_id = $1 AND b.company_id = $2 AND c.active";

const BY_NUMBER_SQL: &str = "\
SELECT id, name, tax_number, line1, line2, postal_code, city, country, active \
  FROM companies.companies WHERE tax_number = $1";

const NAMES_SQL: &str = "SELECT id, name, tax_number FROM companies.companies WHERE id = ANY ($1)";

#[derive(sqlx::FromRow)]
pub(crate) struct CompanyRow {
    id: String,
    name: String,
    tax_number: String,
    line1: String,
    line2: String,
    postal_code: String,
    city: String,
    country: String,
    active: bool,
}

/// The columns of a left join of `companies.limits`.
#[derive(sqlx::FromRow)]
pub(crate) struct LimitRow {
    limit_amount: Option<i64>,
    limit_currency: Option<String>,
}

impl LimitRow {
    pub(crate) fn limit(self) -> Option<OrderLimit> {
        let (amount, currency) = self.limit_amount.zip(self.limit_currency)?;
        Some(OrderLimit { amount, currency })
    }
}

#[derive(sqlx::FromRow)]
struct BuyerCompanyRow {
    #[sqlx(flatten)]
    company: CompanyRow,
    #[sqlx(flatten)]
    limit: LimitRow,
}

impl CompanyRow {
    pub(crate) fn found(self) -> FoundCompany {
        FoundCompany {
            company: Company {
                id: self.id,
                name: self.name,
                tax_number: self.tax_number,
                address: CompanyAddress {
                    line1: self.line1,
                    line2: self.line2,
                    postal_code: self.postal_code,
                    city: self.city,
                    country: self.country,
                },
                order_limit: None,
            },
            active: self.active,
        }
    }
}

impl Service {
    pub(crate) async fn read_my_companies(&self, identity: &Identity) -> Result<MyCompanies, Error> {
        let user = identity
            .user_id()
            .ok_or_else(|| Error::invalid("my companies needs the caller's identity"))?;
        let rows: Vec<CompanyRow> = sqlx::query_as(MY_COMPANIES_SQL)
            .bind(user)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let items = rows.into_iter().map(|row| row.found().company).collect();
        Ok(MyCompanies { items })
    }

    pub(crate) async fn find_for_buyer(&self, user_id: &str, company_id: &str) -> Result<Option<Company>, Error> {
        let (Some(user), Some(company)) = (uuid_key(user_id), uuid_key(company_id)) else {
            return Ok(None);
        };
        let row: Option<BuyerCompanyRow> = sqlx::query_as(FOR_BUYER_SQL)
            .bind(user)
            .bind(company)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(|row| Company {
            order_limit: row.limit.limit(),
            ..row.company.found().company
        }))
    }

    pub(crate) async fn names_of(&self, company_ids: &[String]) -> Result<Vec<CompanyName>, Error> {
        if company_ids.len() > MAX_COMPANY_IDS {
            return Err(Error::invalid(format!("at most {MAX_COMPANY_IDS} company ids")));
        }
        let ids: Vec<String> = company_ids.iter().filter_map(|id| uuid_key(id)).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(String, String, String)> = sqlx::query_as(NAMES_SQL)
            .bind(ids)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(id, name, tax_number)| CompanyName { id, name, tax_number })
            .collect())
    }

    pub(crate) async fn find_by_number(&self, number: &str) -> Result<Option<FoundCompany>, Error> {
        let Some(number) = tax_number::parse(number) else {
            return Ok(None);
        };
        let row: Option<CompanyRow> = sqlx::query_as(BY_NUMBER_SQL)
            .bind(number)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(CompanyRow::found))
    }
}

#[cfg(test)]
#[path = "reads_tests.rs"]
mod tests;
