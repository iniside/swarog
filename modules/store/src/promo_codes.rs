//! The promo codes an operator keeps: the tables and the one statement that saves a code.

use std::collections::BTreeMap;

use opsapi::Error;
use storeapi::MAX_PRICE;

use crate::catalog::is_uuid_text;
use crate::listing::check_currency;
use crate::promo_rule::SmallestSum;
use crate::rfc3339::is_rfc3339;
use crate::service::{internal, Service};

pub(crate) const CODE_BYTES: std::ops::RangeInclusive<usize> = 4..=32;
pub(crate) const PERCENTS: std::ops::RangeInclusive<i64> = 1..=90;
pub(crate) const MAX_CODE_USES: i64 = 1_000_000_000;
pub(crate) const MAX_CODE_PRODUCTS: usize = 500;

/// A code is switched off, never deleted or renamed: an order keeps it. It is stored in capitals, which
/// is how two spellings of one code meet. `promo_code_products` holds the products of a code that is
/// not for all of them; the products have no foreign key, whose check would lock their rows in a save.
pub(crate) const PROMO_CODE_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.promo_codes (
	code             text        CONSTRAINT promo_codes_pkey PRIMARY KEY CHECK (code ~ '^[A-Z0-9-]{4,32}$'),
	percent          integer     NOT NULL CHECK (percent BETWEEN 1 AND 90),
	starts_at        timestamptz,
	ends_at          timestamptz,
	max_uses         bigint      CHECK (max_uses BETWEEN 1 AND 1000000000),
	once_per_account boolean     NOT NULL,
	smallest_sum     bigint      CHECK (smallest_sum BETWEEN 1 AND 1000000000),
	currency         text        CHECK (currency ~ '^[A-Z]{3}$'),
	all_products     boolean     NOT NULL,
	active           boolean     NOT NULL,
	revision         bigint      NOT NULL DEFAULT 1,
	created_at       timestamptz NOT NULL DEFAULT now(),
	updated_by       text        NOT NULL,
	updated_at       timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT promo_codes_window_check CHECK (starts_at IS NULL OR ends_at IS NULL OR starts_at < ends_at),
	CONSTRAINT promo_codes_sum_check CHECK ((smallest_sum IS NULL) = (currency IS NULL))
);

CREATE TABLE IF NOT EXISTS store.promo_code_products (
	code       text NOT NULL REFERENCES store.promo_codes (code),
	product_id text NOT NULL,
	CONSTRAINT promo_code_products_pkey PRIMARY KEY (code, product_id)
);
"#;

/// Without `p_expected` it adds the code, with it the code is replaced if it is still at that revision.
/// `p_products` is NULL for a code for all products.
pub(crate) const PROMO_CODE_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.save_promo_code(
	p_code text, p_expected bigint, p_percent integer, p_starts_at timestamptz, p_ends_at timestamptz,
	p_max_uses bigint, p_once_per_account boolean, p_smallest_sum bigint, p_currency text, p_products text[],
	p_active boolean, p_by text
) RETURNS TABLE (outcome text, current_revision bigint, unknown_product text)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_revision bigint;
	v_unknown  text;
BEGIN
	-- The code's row is locked before anything else is read, and no product row is.
	SELECT c.revision INTO v_revision FROM store.promo_codes c WHERE c.code = p_code FOR NO KEY UPDATE;
	IF p_expected IS NULL AND v_revision IS NOT NULL THEN
		RETURN QUERY SELECT 'taken'::text, 0::bigint, NULL::text;
		RETURN;
	END IF;
	IF p_expected IS NOT NULL AND v_revision IS DISTINCT FROM p_expected THEN
		RETURN QUERY SELECT CASE WHEN v_revision IS NULL THEN 'unknown' ELSE 'stale' END,
		                    COALESCE(v_revision, 0), NULL::text;
		RETURN;
	END IF;
	IF p_starts_at >= p_ends_at THEN
		RETURN QUERY SELECT 'window'::text, 0::bigint, NULL::text;
		RETURN;
	END IF;
	SELECT u.id INTO v_unknown FROM unnest(p_products) AS u(id)
	 WHERE NOT EXISTS (SELECT 1 FROM store.products p WHERE p.id = u.id) ORDER BY u.id LIMIT 1;
	IF v_unknown IS NOT NULL THEN
		RETURN QUERY SELECT 'no_product'::text, 0::bigint, v_unknown;
		RETURN;
	END IF;

	IF p_expected IS NULL THEN
		INSERT INTO store.promo_codes AS c
		       (code, percent, starts_at, ends_at, max_uses, once_per_account, smallest_sum, currency,
		        all_products, active, updated_by)
		VALUES (p_code, p_percent, p_starts_at, p_ends_at, p_max_uses, p_once_per_account, p_smallest_sum,
		        p_currency, p_products IS NULL, p_active, p_by)
		ON CONFLICT (code) DO NOTHING
		RETURNING c.revision INTO v_revision;
		IF v_revision IS NULL THEN
			RETURN QUERY SELECT 'taken'::text, 0::bigint, NULL::text;
			RETURN;
		END IF;
	ELSE
		UPDATE store.promo_codes c
		   SET percent = p_percent, starts_at = p_starts_at, ends_at = p_ends_at, max_uses = p_max_uses,
		       once_per_account = p_once_per_account, smallest_sum = p_smallest_sum, currency = p_currency,
		       all_products = p_products IS NULL, active = p_active, revision = c.revision + 1,
		       updated_by = p_by, updated_at = now()
		 WHERE c.code = p_code
		RETURNING c.revision INTO v_revision;
		DELETE FROM store.promo_code_products n
		 WHERE n.code = p_code AND n.product_id <> ALL (COALESCE(p_products, '{}'));
	END IF;
	INSERT INTO store.promo_code_products (code, product_id)
	SELECT DISTINCT p_code, u.id FROM unnest(p_products) AS u(id)
	ON CONFLICT DO NOTHING;
	RETURN QUERY SELECT 'saved'::text, v_revision, NULL::text;
END
$fn$;
"#;

const SAVE_SQL: &str = "SELECT outcome, current_revision, unknown_product \
  FROM store.save_promo_code($1, $2, $3, $4::timestamptz, $5::timestamptz, $6, $7, $8, $9, $10, $11, $12)";

/// The one spelling of a code, or `None` for a text that cannot be one.
pub(crate) fn code_of(typed: &str) -> Option<String> {
    let allowed = |c: u8| c.is_ascii_alphanumeric() || c == b'-';
    (CODE_BYTES.contains(&typed.len()) && typed.bytes().all(allowed)).then(|| typed.to_ascii_uppercase())
}

/// All an operator sets on a code beside the code itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeSettings {
    pub(crate) percent: i64,
    /// RFC 3339; the code is in force from `starts_at` until just before `ends_at`.
    pub(crate) starts_at: Option<String>,
    pub(crate) ends_at: Option<String>,
    pub(crate) max_uses: Option<i64>,
    pub(crate) once_per_account: bool,
    pub(crate) smallest_sum: Option<SmallestSum>,
    /// The ids of the products it applies to; `None` is every product.
    pub(crate) products: Option<Vec<String>>,
    pub(crate) active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodeSaved {
    Saved,
    /// Another save came first; the code is as it left it, at this revision.
    Stale(u64),
    /// The code exists already, on or off.
    Taken,
}

impl CodeSettings {
    /// Every setting that breaks a rule, by its field.
    pub(crate) fn problems(&self) -> BTreeMap<&'static str, String> {
        let mut broken = BTreeMap::new();
        if !PERCENTS.contains(&self.percent) {
            let (least, most) = (PERCENTS.start(), PERCENTS.end());
            broken.insert("percent", format!("the percentage must be {least}..={most}"));
        }
        for (field, bound) in [("starts_at", &self.starts_at), ("ends_at", &self.ends_at)] {
            if bound.as_deref().is_some_and(|b| !is_rfc3339(b)) {
                broken.insert(field, "the time must be an RFC 3339 timestamp".into());
            }
        }
        if self.max_uses.is_some_and(|n| !(1..=MAX_CODE_USES).contains(&n)) {
            broken.insert("max_uses", format!("the limit of uses must be 1..={MAX_CODE_USES}"));
        }
        if let Some(sum) = &self.smallest_sum {
            if !(1..=MAX_PRICE).contains(&sum.amount) {
                broken.insert("smallest_sum", format!("the smallest sum must be 1..={MAX_PRICE}"));
            }
            if let Err(e) = check_currency(&sum.currency) {
                broken.insert("currency", e.msg);
            }
        }
        if let Some(ids) = &self.products {
            if ids.is_empty() || ids.len() > MAX_CODE_PRODUCTS {
                let problem = format!("a code for named products names 1..={MAX_CODE_PRODUCTS} of them");
                broken.insert("products", problem);
            } else if ids.iter().any(|id| !is_uuid_text(id)) {
                broken.insert("products", "a product is named by its id".into());
            }
        }
        broken
    }
}

impl Service {
    /// Adds the code when `expected` is `None`, else replaces its settings if it is still at that
    /// revision.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the admin page of the codes (SWG-868) calls it")
    )]
    pub(crate) async fn save_promo_code(
        &self,
        code: &str,
        expected: Option<u64>,
        settings: &CodeSettings,
        operator: &str,
    ) -> Result<CodeSaved, Error> {
        let code = code_of(code).ok_or_else(|| {
            let (least, most) = (CODE_BYTES.start(), CODE_BYTES.end());
            Error::invalid(format!("the code must be {least}..={most} letters, digits and hyphens"))
        })?;
        if let Some((field, problem)) = settings.problems().into_iter().next() {
            return Err(Error::invalid(format!("{field}: {problem}")));
        }
        let out_of_range = |_| Error::invalid("the revision is out of range");
        let expected = expected.map(i64::try_from).transpose().map_err(out_of_range)?;
        let (outcome, revision, unknown): (String, i64, Option<String>) = sqlx::query_as(SAVE_SQL)
            .bind(&code)
            .bind(expected)
            .bind(settings.percent as i32)
            .bind(&settings.starts_at)
            .bind(&settings.ends_at)
            .bind(settings.max_uses)
            .bind(settings.once_per_account)
            .bind(settings.smallest_sum.as_ref().map(|s| s.amount))
            .bind(settings.smallest_sum.as_ref().map(|s| s.currency.as_str()))
            .bind(&settings.products)
            .bind(settings.active)
            .bind(operator)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "saved" => Ok(CodeSaved::Saved),
            "stale" => Ok(CodeSaved::Stale(revision.max(0) as u64)),
            "taken" => Ok(CodeSaved::Taken),
            "window" => Err(Error::invalid("ends_at: the end must be after the start")),
            "no_product" => Err(Error::invalid(format!(
                "products: no such product {}",
                unknown.unwrap_or_default()
            ))),
            _ => Err(Error::not_found("no such code")),
        }
    }
}

#[cfg(test)]
#[path = "promo_codes_tests.rs"]
pub(crate) mod tests;
