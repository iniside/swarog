//! The price lists a feeder keeps for companies, taken in runs of several calls: `price_feeds` names the run of
//! each source that counts, so finishing one changes every list at once.

use std::collections::HashSet;

use opsapi::Error;
use storeapi::{PriceListDecl, PriceRunAnswer, MAX_EXTERNAL_REF_BYTES, MAX_FEED_BATCH, MAX_PRICE_LIST_NAME_BYTES};

use crate::catalog::{check_currency, check_external_ref, check_feed_source, check_price};
use crate::families::check_line;
use crate::service::{internal, Service};

/// The lists of the run `finished_run` count; those of `newest_run` are still coming when it is another one.
/// One statement must read `finished_run` and the rows of that run, since finishing the next deletes them.
pub(crate) const PRICE_LIST_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.price_feeds (
	source       text        CONSTRAINT price_feeds_pkey PRIMARY KEY,
	newest_run   bigint      NOT NULL CHECK (newest_run >= 1),
	finished_run bigint      CHECK (finished_run <= newest_run),
	finished_at  timestamptz
);

CREATE TABLE IF NOT EXISTS store.price_lists (
	source    text   NOT NULL REFERENCES store.price_feeds (source),
	run       bigint NOT NULL,
	reference text   NOT NULL,
	name      text   NOT NULL,
	currency  text   NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	CONSTRAINT price_lists_pkey PRIMARY KEY (source, run, reference)
);

CREATE TABLE IF NOT EXISTS store.price_list_rows (
	source         text   NOT NULL,
	run            bigint NOT NULL,
	list_reference text   NOT NULL,
	product_id     text   NOT NULL REFERENCES store.products (id),
	least_quantity bigint NOT NULL CHECK (least_quantity >= 1),
	price          bigint NOT NULL CHECK (price BETWEEN 0 AND 1000000000),
	CONSTRAINT price_list_rows_pkey PRIMARY KEY (source, run, list_reference, product_id, least_quantity),
	CONSTRAINT price_list_rows_list_fkey FOREIGN KEY (source, run, list_reference)
		REFERENCES store.price_lists (source, run, reference) ON DELETE CASCADE
);
"#;

/// Both take the lock of the source's row first, so a late call of an older run sees the newer one.
pub(crate) const PRICE_LIST_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.put_price_lists(
	p_source text, p_run bigint, p_references text[], p_names text[], p_currencies text[],
	p_row_lists text[], p_row_products text[], p_row_quantities bigint[], p_row_prices bigint[]
) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_newest   bigint;
	v_finished bigint;
BEGIN
	INSERT INTO store.price_feeds (source, newest_run) VALUES (p_source, p_run) ON CONFLICT (source) DO NOTHING;
	SELECT f.newest_run, f.finished_run INTO v_newest, v_finished
	  FROM store.price_feeds f WHERE f.source = p_source FOR NO KEY UPDATE;
	IF p_run < v_newest OR p_run = v_finished THEN
		RETURN 'closed';
	END IF;
	IF p_run > v_newest THEN
		UPDATE store.price_feeds f SET newest_run = p_run WHERE f.source = p_source;
		DELETE FROM store.price_lists l WHERE l.source = p_source AND l.run IS DISTINCT FROM v_finished;
	END IF;

	IF EXISTS (SELECT 1 FROM unnest(p_references, p_currencies) AS i(reference, currency)
	             JOIN store.price_lists l ON l.source = p_source AND l.run = p_run AND l.reference = i.reference
	            WHERE l.currency <> i.currency) THEN
		RETURN 'currency';
	END IF;
	INSERT INTO store.price_lists (source, run, reference, name, currency)
	SELECT p_source, p_run, i.reference, i.name, i.currency
	  FROM unnest(p_references, p_names, p_currencies) AS i(reference, name, currency)
	ON CONFLICT (source, run, reference) DO UPDATE SET name = EXCLUDED.name;

	INSERT INTO store.price_list_rows AS cur (source, run, list_reference, product_id, least_quantity, price)
	SELECT p_source, p_run, i.list, p.id, i.quantity, min(i.price)
	  FROM unnest(p_row_lists, p_row_products, p_row_quantities, p_row_prices) AS i(list, product, quantity, price)
	  JOIN store.products p ON p.source = p_source AND p.external_ref = i.product
	 GROUP BY i.list, p.id, i.quantity
	ON CONFLICT (source, run, list_reference, product_id, least_quantity) DO UPDATE
	   SET price = EXCLUDED.price WHERE cur.price > EXCLUDED.price;
	RETURN 'accepted';
END
$fn$;

CREATE OR REPLACE FUNCTION store.finish_price_run(p_source text, p_run bigint) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_newest   bigint;
	v_finished bigint;
BEGIN
	INSERT INTO store.price_feeds (source, newest_run) VALUES (p_source, p_run) ON CONFLICT (source) DO NOTHING;
	SELECT f.newest_run, f.finished_run INTO v_newest, v_finished
	  FROM store.price_feeds f WHERE f.source = p_source FOR NO KEY UPDATE;
	IF p_run = v_finished THEN
		RETURN 'accepted';
	END IF;
	IF p_run < v_newest THEN
		RETURN 'closed';
	END IF;
	UPDATE store.price_feeds f SET newest_run = p_run, finished_run = p_run, finished_at = now()
	 WHERE f.source = p_source;
	DELETE FROM store.price_lists l WHERE l.source = p_source AND l.run <> p_run;
	RETURN 'accepted';
END
$fn$;
"#;

const PUT_SQL: &str = "SELECT store.put_price_lists($1, $2, $3, $4, $5, $6, $7, $8, $9)";
const FINISH_SQL: &str = "SELECT store.finish_price_run($1, $2)";

fn check_run(run: i64) -> Result<(), Error> {
    if run < 1 {
        return Err(Error::invalid("run must be at least 1"));
    }
    Ok(())
}

fn check_lists(lists: &[PriceListDecl]) -> Result<(), Error> {
    if lists.len() > MAX_FEED_BATCH {
        return Err(Error::invalid(format!("at most {MAX_FEED_BATCH} price lists per call")));
    }
    if lists.iter().map(|l| l.rows.len()).sum::<usize>() > MAX_FEED_BATCH {
        return Err(Error::invalid(format!("at most {MAX_FEED_BATCH} price rows per call")));
    }
    let mut seen = HashSet::new();
    for l in lists {
        check_line("price list reference", &l.reference, MAX_EXTERNAL_REF_BYTES)?;
        if !seen.insert(l.reference.as_str()) {
            return Err(Error::invalid(format!("price list {:?} appears twice", l.reference)));
        }
        check_line("price list name", &l.name, MAX_PRICE_LIST_NAME_BYTES)?;
        check_currency(&l.currency)?;
        for r in &l.rows {
            check_external_ref(&r.external_ref)?;
            if r.least_quantity < 1 {
                return Err(Error::invalid("least_quantity must be at least 1"));
            }
            check_price(r.price)?;
        }
    }
    Ok(())
}

fn answer(said: &str) -> Result<PriceRunAnswer, Error> {
    match said {
        "accepted" => Ok(PriceRunAnswer::Accepted),
        "closed" => Ok(PriceRunAnswer::Closed),
        "currency" => Err(Error::invalid("a price list has one currency in a run")),
        other => Err(internal(format!("a price run answered {other:?}"))),
    }
}

impl Service {
    /// `PriceLists::put_price_lists`.
    pub(crate) async fn put_price_lists(
        &self,
        source: String,
        run: i64,
        lists: Vec<PriceListDecl>,
    ) -> Result<PriceRunAnswer, Error> {
        check_feed_source(&source)?;
        check_run(run)?;
        check_lists(&lists)?;
        let col = |f: fn(&PriceListDecl) -> &str| lists.iter().map(f).collect::<Vec<_>>();
        let rows: Vec<_> = lists
            .iter()
            .flat_map(|l| l.rows.iter().map(|r| (l.reference.as_str(), r)))
            .collect();
        let said: String = sqlx::query_scalar(PUT_SQL)
            .bind(&source)
            .bind(run)
            .bind(col(|l| &l.reference))
            .bind(col(|l| &l.name))
            .bind(col(|l| &l.currency))
            .bind(rows.iter().map(|(list, _)| *list).collect::<Vec<_>>())
            .bind(rows.iter().map(|(_, r)| r.external_ref.as_str()).collect::<Vec<_>>())
            .bind(rows.iter().map(|(_, r)| r.least_quantity).collect::<Vec<_>>())
            .bind(rows.iter().map(|(_, r)| r.price).collect::<Vec<_>>())
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        answer(&said)
    }

    /// `PriceLists::finish_price_run`.
    pub(crate) async fn finish_price_run(&self, source: String, run: i64) -> Result<PriceRunAnswer, Error> {
        check_feed_source(&source)?;
        check_run(run)?;
        let said: String = sqlx::query_scalar(FINISH_SQL)
            .bind(&source)
            .bind(run)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        answer(&said)
    }
}

#[cfg(test)]
#[path = "price_lists_tests.rs"]
mod tests;
