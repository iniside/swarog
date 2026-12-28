//! What the operator does with the companies themselves: makes, changes and lists them.

use companiesapi::{
    CompanyAddress, FoundCompany, MAX_COMPANY_CITY_BYTES, MAX_COMPANY_LINE_BYTES, MAX_COMPANY_NAME_BYTES,
    MAX_COMPANY_POSTAL_CODE_BYTES,
};
use opsapi::Error;

use crate::reads::CompanyRow;
use crate::schema::TAX_NUMBER_KEY;
use crate::service::{internal, uuid_key, Service};
use crate::tax_number;

/// How many companies or people one read answers.
pub(crate) const PAGE_ROWS: i64 = 50;

pub(crate) const TAX_NUMBER_TAKEN: &str = "another company has this tax_number";

/// The field of a draft that is refused, and why.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refused {
    pub(crate) field: &'static str,
    pub(crate) message: String,
}

impl From<Refused> for Error {
    fn from(refused: Refused) -> Error {
        Error::invalid(refused.message)
    }
}

fn refused(field: &'static str, what: impl std::fmt::Display) -> Refused {
    Refused {
        field,
        message: format!("{field} {what}"),
    }
}

const CREATE_SQL: &str = "\
INSERT INTO companies.companies (name, tax_number, line1, line2, postal_code, city, country, active) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id";

const CHANGE_SQL: &str = "\
UPDATE companies.companies \
   SET name = $1, tax_number = $2, line1 = $3, line2 = $4, postal_code = $5, city = $6, country = $7, \
       active = $8, version = version + 1, updated_at = now() \
 WHERE id = $9 AND version = $10";

const ONE_SQL: &str = "\
SELECT id, name, tax_number, line1, line2, postal_code, city, country, active, version, \
       (SELECT count(*) FROM companies.people() p WHERE p.company_id = c.id) AS people, \
       (SELECT count(*) FROM companies.managers m WHERE m.company_id = c.id) AS managers \
  FROM companies.companies c WHERE id = $1";

const PAGE_SQL: &str = "\
SELECT id, name, tax_number, line1, line2, postal_code, city, country, active, version, \
       (SELECT count(*) FROM companies.people() p WHERE p.company_id = c.id) AS people, \
       (SELECT count(*) FROM companies.managers m WHERE m.company_id = c.id) AS managers \
  FROM companies.companies c \
 WHERE (strpos(lower(name), lower($1)) > 0 OR ($2 <> '' AND strpos(tax_number, $2) > 0)) \
   AND ($3::text IS NULL OR (name, id) > (SELECT a.name, a.id FROM companies.companies a WHERE a.id = $3)) \
 ORDER BY name, id LIMIT $4";

/// A company as the operator writes it.
#[derive(Clone, Debug)]
pub(crate) struct CompanyDraft {
    pub(crate) name: String,
    pub(crate) tax_number: String,
    pub(crate) address: CompanyAddress,
    pub(crate) active: bool,
}

/// A company as the operator sees it; a change of it names the `version`.
#[derive(Debug, PartialEq)]
pub(crate) struct CompanyRecord {
    pub(crate) found: FoundCompany,
    pub(crate) version: i64,
    pub(crate) people: i64,
    pub(crate) managers: i64,
}

#[derive(sqlx::FromRow)]
struct RecordRow {
    #[sqlx(flatten)]
    company: CompanyRow,
    version: i64,
    people: i64,
    managers: i64,
}

impl From<RecordRow> for CompanyRecord {
    fn from(row: RecordRow) -> CompanyRecord {
        CompanyRecord {
            found: row.company.found(),
            version: row.version,
            people: row.people,
            managers: row.managers,
        }
    }
}

pub(crate) fn optional(field: &'static str, value: &str, cap: usize) -> Result<String, Refused> {
    let value = value.trim();
    if value.len() > cap {
        return Err(refused(field, format_args!("must be at most {cap} bytes")));
    }
    if value.chars().any(|c| c.is_control() || invisiblechars::is_invisible(c)) {
        return Err(refused(field, "must not contain control or invisible characters"));
    }
    Ok(value.to_owned())
}

pub(crate) fn required(field: &'static str, value: &str, cap: usize) -> Result<String, Refused> {
    let value = optional(field, value, cap)?;
    if value.is_empty() {
        return Err(refused(field, "is required"));
    }
    Ok(value)
}

/// The draft as it is stored: trimmed, the number without separators and the country in uppercase.
pub(crate) fn check(draft: CompanyDraft) -> Result<CompanyDraft, Refused> {
    let name = required("name", &draft.name, MAX_COMPANY_NAME_BYTES)?;
    let tax_number = tax_number::parse(&draft.tax_number)
        .ok_or_else(|| refused("tax_number", "must be ten digits with a right check digit"))?;
    let address = CompanyAddress {
        line1: required("line1", &draft.address.line1, MAX_COMPANY_LINE_BYTES)?,
        line2: optional("line2", &draft.address.line2, MAX_COMPANY_LINE_BYTES)?,
        postal_code: required("postal_code", &draft.address.postal_code, MAX_COMPANY_POSTAL_CODE_BYTES)?,
        city: required("city", &draft.address.city, MAX_COMPANY_CITY_BYTES)?,
        country: draft.address.country.trim().to_ascii_uppercase(),
    };
    if address.country.len() != 2 || !address.country.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(refused("country", "must be a two-letter code"));
    }
    Ok(CompanyDraft {
        name,
        tax_number,
        address,
        active: draft.active,
    })
}

fn write_error(e: sqlx::Error) -> Error {
    match e.as_database_error().and_then(|db| db.constraint()) {
        Some(TAX_NUMBER_KEY) => Error::conflict(TAX_NUMBER_TAKEN),
        _ => internal(e),
    }
}

fn no_company() -> Error {
    Error::not_found("no such company")
}

impl Service {
    /// Makes a company and answers its id. A number another company has, switched off or not, is `Conflict`.
    pub(crate) async fn create_company(&self, draft: CompanyDraft) -> Result<String, Error> {
        let CompanyDraft {
            name,
            tax_number,
            address,
            active,
        } = check(draft)?;
        sqlx::query_scalar(CREATE_SQL)
            .bind(name)
            .bind(tax_number)
            .bind(address.line1)
            .bind(address.line2)
            .bind(address.postal_code)
            .bind(address.city)
            .bind(address.country)
            .bind(active)
            .fetch_one(&self.pool)
            .await
            .map_err(write_error)
    }

    /// Writes the draft over the company as it was at `version`; `Conflict` when it changed since, and for a number
    /// another company has.
    pub(crate) async fn change_company(&self, id: &str, version: i64, draft: CompanyDraft) -> Result<(), Error> {
        let CompanyDraft {
            name,
            tax_number,
            address,
            active,
        } = check(draft)?;
        let id = uuid_key(id).ok_or_else(no_company)?;
        let changed = sqlx::query(CHANGE_SQL)
            .bind(name)
            .bind(tax_number)
            .bind(address.line1)
            .bind(address.line2)
            .bind(address.postal_code)
            .bind(address.city)
            .bind(address.country)
            .bind(active)
            .bind(&id)
            .bind(version)
            .execute(&self.pool)
            .await
            .map_err(write_error)?;
        if changed.rows_affected() == 1 {
            return Ok(());
        }
        match self.company(&id).await? {
            Some(_) => Err(Error::conflict("the company changed in the meantime")),
            None => Err(no_company()),
        }
    }

    pub(crate) async fn company(&self, id: &str) -> Result<Option<CompanyRecord>, Error> {
        let Some(id) = uuid_key(id) else {
            return Ok(None);
        };
        let row: Option<RecordRow> = sqlx::query_as(ONE_SQL)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(CompanyRecord::from))
    }

    /// At most `PAGE_ROWS` companies by name, those after the company `after`, whose name holds `search` or whose
    /// number holds its digits; true when more follow.
    pub(crate) async fn companies(
        &self,
        search: &str,
        after: Option<&str>,
    ) -> Result<(Vec<CompanyRecord>, bool), Error> {
        let after = after
            .map(|id| uuid_key(id).ok_or_else(|| Error::invalid("malformed cursor")))
            .transpose()?;
        let search = optional("search", search, MAX_COMPANY_NAME_BYTES)?;
        let bare: String = search.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
        let digits = if bare.bytes().all(|b| b.is_ascii_digit()) {
            bare
        } else {
            String::new()
        };
        let rows: Vec<RecordRow> = sqlx::query_as(PAGE_SQL)
            .bind(search)
            .bind(digits)
            .bind(after)
            .bind(PAGE_ROWS + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(one_page(rows.into_iter().map(CompanyRecord::from).collect()))
    }
}

/// The first `PAGE_ROWS` of one row more than them, and whether that one was there.
pub(crate) fn one_page<T>(mut rows: Vec<T>) -> (Vec<T>, bool) {
    let more = rows.len() as i64 > PAGE_ROWS;
    rows.truncate(PAGE_ROWS as usize);
    (rows, more)
}

#[cfg(test)]
#[path = "operator_tests.rs"]
mod tests;
