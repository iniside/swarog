//! The extras an operator offers with a piece of a product, such as an engraving or a gift wrap: the tables and the
//! one statement that saves an offer. An extra is no product.

use std::collections::BTreeMap;

use opsapi::Error;
use storeapi::{MAX_EXTERNAL_REF_BYTES, MAX_PRICE, MAX_VAT_RATE_BP};

use crate::delivery::check_key;
use crate::families::check_line;
use crate::listing::check_currency;
use crate::service::{internal, Service};

/// Whether an operator can switch an extra on. While it is closed no customer can be sold one.
pub(crate) const SWITCH_IS_OPEN: bool = false;
pub(crate) const SWITCH_CLOSED: &str =
    "no extra can be switched on yet, because orders, refunds, mails, the ERP order and the shop page do not count extras in \
     this release";

pub(crate) const MAX_EXTRA_OFFERS: usize = 50;
pub(crate) const MAX_EXTRA_NAME_BYTES: usize = 80;
pub(crate) const MAX_EXTRA_TEXT_BYTES: usize = 300;
/// The most characters an offer can let a customer write.
pub(crate) const MAX_ENGRAVED_CHARS: i64 = 100;
pub(crate) const MAX_EXTRA_CATEGORIES: usize = 50;
pub(crate) const MAX_EXTRA_PRODUCTS: usize = 500;

/// An offer is switched off, never deleted: an order keeps its key. `price` is for one piece. `text_max` is how many
/// characters the customer can write, null for an extra without a text. `no_return` takes away the right to send the
/// piece back. The products have no foreign key, whose check would lock their rows in a save.
///
/// `store.save_extra_offer` adds an offer without `p_expected`; with it the offer is replaced if it is still at that
/// revision. `p_ids` are the categories or the products that `p_applies_to` speaks of.
pub(crate) const EXTRA_OFFERS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.extra_offers (
	key         text        CONSTRAINT extra_offers_pkey PRIMARY KEY
		CHECK (key ~ '^[a-z0-9][a-z0-9-]{0,31}$'),
	name_pl     text        NOT NULL CHECK (octet_length(name_pl) BETWEEN 1 AND 80),
	name_en     text        NOT NULL CHECK (octet_length(name_en) BETWEEN 1 AND 80),
	text_pl     text        NOT NULL CHECK (octet_length(text_pl) BETWEEN 1 AND 300),
	text_en     text        NOT NULL CHECK (octet_length(text_en) BETWEEN 1 AND 300),
	price       bigint      NOT NULL CHECK (price BETWEEN 0 AND 1000000000),
	currency    text        NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	vat_rate_bp integer     NOT NULL CHECK (vat_rate_bp BETWEEN 0 AND 10000),
	erp_ref     text        CHECK (octet_length(erp_ref) BETWEEN 1 AND 128),
	text_max    integer     CHECK (text_max BETWEEN 1 AND 100),
	no_return   boolean     NOT NULL,
	applies_to  text        NOT NULL CHECK (applies_to IN ('all', 'categories', 'products')),
	active      boolean     NOT NULL,
	revision    bigint      NOT NULL DEFAULT 1,
	updated_by  text        NOT NULL,
	updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.extra_offer_categories (
	offer_key   text NOT NULL REFERENCES store.extra_offers (key),
	category_id text NOT NULL REFERENCES store.categories (id),
	CONSTRAINT extra_offer_categories_pkey PRIMARY KEY (offer_key, category_id)
);

CREATE TABLE IF NOT EXISTS store.extra_offer_products (
	offer_key  text NOT NULL REFERENCES store.extra_offers (key),
	product_id text NOT NULL,
	CONSTRAINT extra_offer_products_pkey PRIMARY KEY (offer_key, product_id)
);

CREATE OR REPLACE FUNCTION store.save_extra_offer(
	p_key text, p_expected bigint, p_name_pl text, p_name_en text, p_text_pl text, p_text_en text, p_price bigint,
	p_currency text, p_vat_rate_bp integer, p_erp_ref text, p_text_max integer, p_no_return boolean,
	p_applies_to text, p_ids text[], p_active boolean, p_by text, p_most bigint
) RETURNS TABLE (outcome text, current_revision bigint, unknown_id text)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_revision bigint;
	v_unknown  text;
BEGIN
	SELECT e.revision INTO v_revision FROM store.extra_offers e WHERE e.key = p_key FOR NO KEY UPDATE;
	IF p_expected IS NULL AND v_revision IS NOT NULL THEN
		RETURN QUERY SELECT 'taken'::text, 0::bigint, NULL::text;
		RETURN;
	END IF;
	IF p_expected IS NOT NULL AND v_revision IS DISTINCT FROM p_expected THEN
		RETURN QUERY SELECT CASE WHEN v_revision IS NULL THEN 'unknown' ELSE 'stale' END, COALESCE(v_revision, 0),
		                    NULL::text;
		RETURN;
	END IF;
	IF p_erp_ref IS NULL
	   AND EXISTS (SELECT 1 FROM store.products p WHERE p.source = 'erp' AND p.retired_at IS NULL) THEN
		RETURN QUERY SELECT 'no_erp_product'::text, 0::bigint, NULL::text;
		RETURN;
	END IF;
	IF p_applies_to = 'categories' THEN
		SELECT u.id INTO v_unknown FROM unnest(p_ids) AS u(id)
		 WHERE NOT EXISTS (SELECT 1 FROM store.categories c WHERE c.id = u.id) ORDER BY u.id LIMIT 1;
	ELSIF p_applies_to = 'products' THEN
		SELECT u.id INTO v_unknown FROM unnest(p_ids) AS u(id)
		 WHERE NOT EXISTS (SELECT 1 FROM store.products p WHERE p.id = u.id) ORDER BY u.id LIMIT 1;
	END IF;
	IF v_unknown IS NOT NULL THEN
		RETURN QUERY SELECT 'unknown_id'::text, 0::bigint, v_unknown;
		RETURN;
	END IF;

	IF p_expected IS NULL THEN
		IF (SELECT count(*) FROM store.extra_offers) >= p_most THEN
			RETURN QUERY SELECT 'full'::text, 0::bigint, NULL::text;
			RETURN;
		END IF;
		INSERT INTO store.extra_offers AS e
		       (key, name_pl, name_en, text_pl, text_en, price, currency, vat_rate_bp, erp_ref, text_max, no_return,
		        applies_to, active, updated_by)
		VALUES (p_key, p_name_pl, p_name_en, p_text_pl, p_text_en, p_price, p_currency, p_vat_rate_bp, p_erp_ref,
		        p_text_max, p_no_return, p_applies_to, p_active, p_by)
		ON CONFLICT (key) DO NOTHING
		RETURNING e.revision INTO v_revision;
		IF v_revision IS NULL THEN
			RETURN QUERY SELECT 'taken'::text, 0::bigint, NULL::text;
			RETURN;
		END IF;
	ELSE
		UPDATE store.extra_offers e
		   SET name_pl = p_name_pl, name_en = p_name_en, text_pl = p_text_pl, text_en = p_text_en, price = p_price,
		       currency = p_currency, vat_rate_bp = p_vat_rate_bp, erp_ref = p_erp_ref, text_max = p_text_max,
		       no_return = p_no_return, applies_to = p_applies_to, active = p_active, revision = e.revision + 1,
		       updated_by = p_by, updated_at = now()
		 WHERE e.key = p_key
		RETURNING e.revision INTO v_revision;
		DELETE FROM store.extra_offer_categories c
		 WHERE c.offer_key = p_key AND (p_applies_to <> 'categories' OR c.category_id <> ALL (p_ids));
		DELETE FROM store.extra_offer_products n
		 WHERE n.offer_key = p_key AND (p_applies_to <> 'products' OR n.product_id <> ALL (p_ids));
	END IF;
	IF p_applies_to = 'categories' THEN
		INSERT INTO store.extra_offer_categories (offer_key, category_id)
		SELECT DISTINCT p_key, u.id FROM unnest(p_ids) AS u(id) ON CONFLICT DO NOTHING;
	ELSIF p_applies_to = 'products' THEN
		INSERT INTO store.extra_offer_products (offer_key, product_id)
		SELECT DISTINCT p_key, u.id FROM unnest(p_ids) AS u(id) ON CONFLICT DO NOTHING;
	END IF;
	RETURN QUERY SELECT 'saved'::text, v_revision, NULL::text;
END
$fn$;
"#;

const SAVE_SQL: &str = "SELECT outcome, current_revision, unknown_id FROM store.save_extra_offer( \
  $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)";

/// The products an extra is offered with, by the ids of the categories or of the products themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AppliesTo {
    All,
    Categories(Vec<String>),
    Products(Vec<String>),
}

impl AppliesTo {
    fn stored(&self) -> (&'static str, &[String]) {
        match self {
            AppliesTo::All => ("all", &[]),
            AppliesTo::Categories(ids) => ("categories", ids),
            AppliesTo::Products(ids) => ("products", ids),
        }
    }
}

/// All an operator sets on an offer beside its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExtraSettings {
    pub(crate) name_pl: String,
    pub(crate) name_en: String,
    pub(crate) text_pl: String,
    pub(crate) text_en: String,
    /// For one piece.
    pub(crate) price: i64,
    pub(crate) currency: String,
    pub(crate) vat_rate_bp: i64,
    pub(crate) erp_ref: Option<String>,
    /// The most characters of the customer's text; `None` takes no text.
    pub(crate) text_max: Option<i64>,
    pub(crate) no_return: bool,
    pub(crate) applies_to: AppliesTo,
    pub(crate) active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExtraSaved {
    Saved,
    /// Another save came first; the offer is as it left it, at this revision.
    Stale(u64),
    /// An offer with the key exists already.
    Taken,
    /// The shop sells products of an ERP and the offer names none.
    NoErpProduct,
}

fn check_range(what: &str, value: i64, min: i64, max: i64) -> Result<(), Error> {
    if !(min..=max).contains(&value) {
        return Err(Error::invalid(format!("{what} must be {min}..={max}")));
    }
    Ok(())
}

fn check_named(what: &str, ids: &[String], most: usize) -> Result<(), Error> {
    if ids.is_empty() || ids.len() > most {
        return Err(Error::invalid(format!("name 1 to {most} {what}")));
    }
    Ok(())
}

impl ExtraSettings {
    /// Every setting that breaks a rule, by its field.
    pub(crate) fn problems(&self) -> BTreeMap<&'static str, String> {
        let line = |what, value: &str, most| check_line(what, value, most);
        let checks = [
            ("name_pl", line("the name", &self.name_pl, MAX_EXTRA_NAME_BYTES)),
            ("name_en", line("the name", &self.name_en, MAX_EXTRA_NAME_BYTES)),
            ("text_pl", line("the description", &self.text_pl, MAX_EXTRA_TEXT_BYTES)),
            ("text_en", line("the description", &self.text_en, MAX_EXTRA_TEXT_BYTES)),
            ("price", check_range("the price", self.price, 0, MAX_PRICE)),
            ("currency", check_currency(&self.currency)),
            (
                "vat_rate_bp",
                check_range("the VAT rate", self.vat_rate_bp, 0, MAX_VAT_RATE_BP.into()),
            ),
            (
                "erp_ref",
                self.erp_ref
                    .as_ref()
                    .map_or(Ok(()), |r| check_line("the ERP product", r, MAX_EXTERNAL_REF_BYTES)),
            ),
            (
                "text_max",
                self.text_max
                    .map_or(Ok(()), |n| check_range("the length", n, 1, MAX_ENGRAVED_CHARS)),
            ),
            match &self.applies_to {
                AppliesTo::All => ("applies_to", Ok(())),
                AppliesTo::Categories(ids) => ("categories", check_named("categories", ids, MAX_EXTRA_CATEGORIES)),
                AppliesTo::Products(ids) => ("add_products", check_named("products", ids, MAX_EXTRA_PRODUCTS)),
            },
        ];
        let broken = checks.into_iter().filter_map(|(field, c)| Some((field, c.err()?.msg)));
        broken.collect()
    }
}

impl Service {
    /// Adds the offer `key` without `expected`, else replaces its settings if it is still at that revision.
    pub(crate) async fn save_extra_offer(
        &self,
        key: &str,
        expected: Option<u64>,
        settings: &ExtraSettings,
        operator: &str,
    ) -> Result<ExtraSaved, Error> {
        if settings.active && !SWITCH_IS_OPEN {
            return Err(Error::conflict(SWITCH_CLOSED));
        }
        self.write_extra_offer(key, expected, settings, operator).await
    }

    /// [`Service::save_extra_offer`] that does not look at the switch.
    pub(crate) async fn write_extra_offer(
        &self,
        key: &str,
        expected: Option<u64>,
        settings: &ExtraSettings,
        operator: &str,
    ) -> Result<ExtraSaved, Error> {
        check_key(key)?;
        if let Some((field, problem)) = settings.problems().into_iter().next() {
            return Err(Error::invalid(format!("{field}: {problem}")));
        }
        let out_of_range = |_| Error::invalid("the revision is out of range");
        let expected = expected.map(i64::try_from).transpose().map_err(out_of_range)?;
        let (applies_to, ids) = settings.applies_to.stored();
        let (outcome, revision, unknown): (String, i64, Option<String>) = sqlx::query_as(SAVE_SQL)
            .bind(key)
            .bind(expected)
            .bind(&settings.name_pl)
            .bind(&settings.name_en)
            .bind(&settings.text_pl)
            .bind(&settings.text_en)
            .bind(settings.price)
            .bind(&settings.currency)
            .bind(settings.vat_rate_bp as i32)
            .bind(&settings.erp_ref)
            .bind(settings.text_max.map(|n| n as i32))
            .bind(settings.no_return)
            .bind(applies_to)
            .bind(ids)
            .bind(settings.active)
            .bind(operator)
            .bind(MAX_EXTRA_OFFERS as i64)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "saved" => Ok(ExtraSaved::Saved),
            "stale" => Ok(ExtraSaved::Stale(revision.max(0) as u64)),
            "taken" => Ok(ExtraSaved::Taken),
            "no_erp_product" => Ok(ExtraSaved::NoErpProduct),
            "unknown_id" => Err(Error::invalid(format!(
                "{applies_to}: there is no {}",
                unknown.unwrap_or_default()
            ))),
            "full" => Err(Error::conflict(format!(
                "the store holds at most {MAX_EXTRA_OFFERS} extras; reuse one that is off"
            ))),
            _ => Err(Error::not_found("no such extra")),
        }
    }
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no caller outside the tests until a quote and a product answer extras"
    )
)]
#[path = "extras_for.rs"]
mod extras_for;

#[cfg(test)]
#[path = "extra_offers_tests.rs"]
pub(crate) mod tests;
