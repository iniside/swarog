//! The price list an operator gave a company, what it makes products cost, and who may ask for that.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use companiesapi::{Company, CompanyDirectory};
use opsapi::{Error, Identity};
use storeapi::{CompanyPrice, PriceBreak, COMPANY_NOT_ALLOWED, COMPANY_NO_ANSWER, MAX_PRICED_PRODUCTS};

use crate::cart_rule::{breaks, QuantityPrice};
use crate::catalog::is_uuid_text;
use crate::delivery::is_goods;
use crate::service::{caller, internal, Service};
use crate::vat::net_of;

/// Gives a company without a list one; a row whose list was taken away is one without.
const GIVE_SQL: &str = "\
INSERT INTO store.company_price_lists AS cur (company_id, source, list_reference, updated_by) \
VALUES ($1, $2, $3, $4) \
ON CONFLICT (company_id) DO UPDATE \
   SET source = EXCLUDED.source, list_reference = EXCLUDED.list_reference, updated_by = EXCLUDED.updated_by, \
       updated_at = now(), revision = cur.revision + 1 \
 WHERE cur.source IS NULL";

const CHANGE_SQL: &str = "\
UPDATE store.company_price_lists \
   SET source = $3, list_reference = $4, updated_by = $5, updated_at = now(), revision = revision + 1 \
 WHERE company_id = $1 AND revision = $2";

const ASSIGNMENT_SQL: &str = "\
SELECT source, list_reference, revision, updated_by FROM store.company_price_lists WHERE company_id = $1";

/// A price list as its feeder names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListKey {
    pub(crate) source: String,
    pub(crate) reference: String,
}

/// What a company has now; `list` is `None` once it was taken away.
pub(crate) struct Assignment {
    pub(crate) list: Option<ListKey>,
    pub(crate) revision: i64,
    pub(crate) updated_by: String,
}

impl Service {
    pub(crate) async fn assignment(&self, company_id: &str) -> Result<Option<Assignment>, Error> {
        let row: Option<(Option<String>, Option<String>, i64, String)> = sqlx::query_as(ASSIGNMENT_SQL)
            .bind(company_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(|(source, reference, revision, updated_by)| Assignment {
            list: source
                .zip(reference)
                .map(|(source, reference)| ListKey { source, reference }),
            revision,
            updated_by,
        }))
    }

    /// False, and nothing written, when the company already has a list.
    pub(crate) async fn give_price_list(&self, company_id: &str, list: &ListKey, by: &str) -> Result<bool, Error> {
        let done = sqlx::query(GIVE_SQL)
            .bind(company_id)
            .bind(&list.source)
            .bind(&list.reference)
            .bind(by)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(done.rows_affected() == 1)
    }

    /// Changes or, with no `list`, takes away the list, only from the revision the operator saw; false when the
    /// row is at another.
    pub(crate) async fn change_price_list(
        &self,
        company_id: &str,
        revision: i64,
        list: Option<&ListKey>,
        by: &str,
    ) -> Result<bool, Error> {
        let done = sqlx::query(CHANGE_SQL)
            .bind(company_id)
            .bind(revision)
            .bind(list.map(|l| &l.source))
            .bind(list.map(|l| &l.reference))
            .bind(by)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(done.rows_affected() == 1)
    }
}

/// `company_id` is the id in `companies`. A list is named by the source that feeds it and its reference, so it
/// outlives the runs; while no finished run names it the public prices count. A company whose list was taken
/// away keeps its row without one, so its revision never comes again.
pub(crate) const COMPANY_PRICE_LISTS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.company_price_lists (
	company_id     text        CONSTRAINT company_price_lists_pkey PRIMARY KEY,
	source         text,
	list_reference text,
	revision       bigint      NOT NULL DEFAULT 1,
	updated_by     text        NOT NULL,
	updated_at     timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT company_price_lists_list_check CHECK ((source IS NULL) = (list_reference IS NULL))
);
"#;

/// Joins to `store.products p` and its offer `o` the rows of the price list of the company whose id is the
/// given parameter, as `c.least_quantities` and `c.prices`. Both are null without a row that counts.
macro_rules! company_rows_join {
    ($company:literal) => {
        concat!(
            "LEFT JOIN LATERAL ( \
               SELECT array_agg(r.least_quantity ORDER BY r.least_quantity) AS least_quantities, \
                      array_agg(r.price ORDER BY r.least_quantity) AS prices \
                 FROM store.company_price_lists a \
                 JOIN store.price_feeds f ON f.source = a.source \
                 JOIN store.price_lists l ON l.source = f.source AND l.run = f.finished_run \
                                         AND l.reference = a.list_reference AND l.currency = o.currency \
                 JOIN store.price_list_rows r ON r.source = l.source AND r.run = l.run \
                                             AND r.list_reference = l.reference AND r.product_id = p.id \
                WHERE a.company_id = ",
            $company,
            ") c ON true "
        )
    };
}
pub(crate) use company_rows_join;

const PRICES_SQL: &str = concat!(
    "SELECT p.id, o.price, o.currency, d.vat_rate_bp, c.least_quantities, c.prices \
       FROM store.products p JOIN store.offers o ON o.product_id = p.id \
       LEFT JOIN store.product_details d ON d.product_id = p.id ",
    company_rows_join!("$2"),
    "WHERE p.id = ANY ($1) AND ",
    is_goods!(),
    " ORDER BY p.id"
);

type PriceRow = (String, i64, String, Option<i32>, Option<Vec<i64>>, Option<Vec<i64>>);

/// Longer than one dial of a peer that is down takes, and well inside the time a request has.
pub(crate) const COMPANIES_DEADLINE: Duration = Duration::from_secs(8);

/// What [`company_rows_join`] answers.
pub(crate) fn quantity_prices(least_quantities: Option<&[i64]>, prices: Option<&[i64]>) -> Vec<QuantityPrice> {
    let rows = least_quantities
        .unwrap_or_default()
        .iter()
        .zip(prices.unwrap_or_default());
    rows.map(|(&least_quantity, &price)| QuantityPrice { least_quantity, price })
        .collect()
}

impl Service {
    /// One question to `companies`. Every error is no answer and never a "no", the `NotFound` of a peer that does not
    /// know the call included.
    pub(crate) async fn ask_companies<T, F>(
        &self,
        question: impl FnOnce(Arc<dyn CompanyDirectory>) -> F,
    ) -> Result<T, Error>
    where
        F: Future<Output = Result<T, Error>>,
    {
        let no_answer = |why: String| {
            tracing::warn!(error = %why, "store: companies did not say what a customer may do for a company");
            Error::unavailable(format!(
                "{COMPANY_NO_ANSWER}: the company could not be checked; nothing was done, try again"
            ))
        };
        let Some(companies) = self.companies.get() else {
            return Err(no_answer("the capability is not wired".into()));
        };
        match tokio::time::timeout(COMPANIES_DEADLINE, question(companies.clone())).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(e)) => Err(no_answer(format!("{:?}: {}", e.status, e.msg))),
            Err(_) => Err(no_answer(format!("no answer within {COMPANIES_DEADLINE:?}"))),
        }
    }

    /// The company, when the caller may buy for it now. A customer who names no company never comes here.
    pub(crate) async fn company_of_buyer(&self, identity: &Identity, company_id: &str) -> Result<Company, Error> {
        let user = caller(identity, "buying for a company")?;
        let not_allowed = || {
            Error::forbidden(format!(
                "{COMPANY_NOT_ALLOWED}: the caller may not buy for this company"
            ))
        };
        if !is_uuid_text(company_id) {
            return Err(not_allowed());
        }
        let asked = company_id.to_owned();
        let company = self.ask_companies(|companies| async move { companies.company_for_buyer(user, asked).await });
        company.await?.ok_or_else(not_allowed)
    }

    /// `Storefront::company_prices`.
    pub(crate) async fn company_prices(
        &self,
        identity: Identity,
        company_id: String,
        mut product_ids: Vec<String>,
    ) -> Result<Vec<CompanyPrice>, Error> {
        if product_ids.len() > MAX_PRICED_PRODUCTS {
            return Err(Error::invalid(format!(
                "at most {MAX_PRICED_PRODUCTS} products per call"
            )));
        }
        let company = self.company_of_buyer(&identity, &company_id).await?;
        product_ids.retain(|id| is_uuid_text(id));
        let rows: Vec<PriceRow> = sqlx::query_as(PRICES_SQL)
            .bind(&product_ids)
            .bind(&company.id)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let price_of = |(product_id, public_price, currency, rate, least_quantities, prices): PriceRow| {
            let listed = quantity_prices(least_quantities.as_deref(), prices.as_deref());
            let of_break = |b: QuantityPrice| PriceBreak {
                least_quantity: b.least_quantity,
                price: b.price,
                net_price: rate.map(|rate| net_of(b.price, rate)),
            };
            CompanyPrice {
                product_id,
                currency,
                public_price,
                breaks: breaks(public_price, &listed).into_iter().map(of_break).collect(),
            }
        };
        Ok(rows.into_iter().map(price_of).collect())
    }
}

#[cfg(test)]
#[path = "company_prices_tests.rs"]
pub(crate) mod tests;
