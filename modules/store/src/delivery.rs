//! The delivery methods an operator keeps: the table, the one statement that saves a method, and the
//! public read of those that are on.

use std::collections::BTreeMap;

use opsapi::Error;
use storeapi::{
    DeliveryMethod, LocalText, DELIVERY_KIND_LOCKER, MAX_DELIVERY_DAYS, MAX_DELIVERY_KEY_BYTES, MAX_DELIVERY_METHODS,
    MAX_DELIVERY_NAME_BYTES, MAX_EXTERNAL_REF_BYTES, MAX_PRICE, MAX_VAT_RATE_BP,
};

use crate::families::check_line;
use crate::listing::check_currency;
use crate::service::{internal, Service};

/// A method is switched off, never deleted: an order keeps its key. `erp_ref` is the reference of the
/// ERP product the delivery is sold as; it is the operator's and no public read answers it.
pub(crate) const DELIVERY_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.delivery_methods (
	key            text        CONSTRAINT delivery_methods_pkey PRIMARY KEY
		CHECK (key ~ '^[a-z0-9][a-z0-9-]{0,31}$'),
	name_pl        text        NOT NULL CHECK (octet_length(name_pl) BETWEEN 1 AND 80),
	name_en        text        NOT NULL CHECK (octet_length(name_en) BETWEEN 1 AND 80),
	price          bigint      NOT NULL CHECK (price BETWEEN 0 AND 1000000000),
	currency       text        NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	free_from      bigint      CHECK (free_from BETWEEN 1 AND 1000000000),
	estimated_days integer     NOT NULL CHECK (estimated_days BETWEEN 0 AND 90),
	erp_ref        text        CHECK (octet_length(erp_ref) BETWEEN 1 AND 128),
	active         boolean     NOT NULL,
	revision       bigint      NOT NULL DEFAULT 1,
	updated_by     text        NOT NULL,
	updated_at     timestamptz NOT NULL DEFAULT now()
);
"#;

/// A method without a row is a courier. The words have no `CHECK`, so a version that knows one more
/// needs no change of the table.
pub(crate) const DELIVERY_KIND_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.delivery_method_kinds (
	method_key text CONSTRAINT delivery_method_kinds_pkey PRIMARY KEY
		REFERENCES store.delivery_methods (key) ON DELETE CASCADE,
	kind       text NOT NULL
);
"#;

/// Whether `store.products p` is goods: not the ERP product that a delivery method or an extra, on or off, is sold
/// as. Only the ERP feed's products can be: the same reference in another source is another product.
/// `NOT IN` over a plain subquery reads the methods and extras once per statement, not once per product.
macro_rules! is_goods {
    () => {
        "(p.source <> 'erp' OR p.external_ref NOT IN \
           (SELECT dm.erp_ref FROM store.delivery_methods dm WHERE dm.erp_ref IS NOT NULL \
            UNION ALL SELECT eo.erp_ref FROM store.extra_offers eo WHERE eo.erp_ref IS NOT NULL))"
    };
}

pub(crate) use is_goods;

/// Without `p_expected` it adds the method, with it the method is replaced if it is still at that revision.
pub(crate) const DELIVERY_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.save_delivery_method(
	p_key text, p_expected bigint, p_name_pl text, p_name_en text, p_price bigint, p_currency text,
	p_free_from bigint, p_estimated_days integer, p_erp_ref text, p_active boolean, p_by text, p_most bigint
) RETURNS TABLE (outcome text, current_revision bigint)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_revision bigint;
BEGIN
	IF p_expected IS NULL THEN
		IF EXISTS (SELECT 1 FROM store.delivery_methods m WHERE m.key = p_key) THEN
			RETURN QUERY SELECT 'taken'::text, 0::bigint;
			RETURN;
		END IF;
		IF (SELECT count(*) FROM store.delivery_methods) >= p_most THEN
			RETURN QUERY SELECT 'full'::text, 0::bigint;
			RETURN;
		END IF;
		INSERT INTO store.delivery_methods AS m
		       (key, name_pl, name_en, price, currency, free_from, estimated_days, erp_ref, active, updated_by)
		VALUES (p_key, p_name_pl, p_name_en, p_price, p_currency, p_free_from, p_estimated_days, p_erp_ref,
		        p_active, p_by)
		ON CONFLICT (key) DO NOTHING
		RETURNING m.revision INTO v_revision;
		RETURN QUERY SELECT CASE WHEN v_revision IS NULL THEN 'taken' ELSE 'saved' END, COALESCE(v_revision, 0);
		RETURN;
	END IF;

	UPDATE store.delivery_methods m
	   SET name_pl = p_name_pl, name_en = p_name_en, price = p_price, currency = p_currency,
	       free_from = p_free_from, estimated_days = p_estimated_days, erp_ref = p_erp_ref, active = p_active,
	       revision = m.revision + 1, updated_by = p_by, updated_at = now()
	 WHERE m.key = p_key AND m.revision = p_expected
	RETURNING m.revision INTO v_revision;
	IF v_revision IS NOT NULL THEN
		RETURN QUERY SELECT 'saved'::text, v_revision;
		RETURN;
	END IF;
	SELECT m.revision INTO v_revision FROM store.delivery_methods m WHERE m.key = p_key;
	RETURN QUERY SELECT CASE WHEN v_revision IS NULL THEN 'unknown' ELSE 'stale' END, COALESCE(v_revision, 0);
END
$fn$;
"#;

/// `store.save_delivery_method` that keeps `p_kind` with a method it adds; null is a courier. An edit
/// leaves the kind as it is.
pub(crate) const DELIVERY_KIND_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.save_delivery_method_of_kind(
	p_key text, p_expected bigint, p_kind text, p_name_pl text, p_name_en text, p_price bigint, p_currency text,
	p_free_from bigint, p_estimated_days integer, p_erp_ref text, p_active boolean, p_by text, p_most bigint
) RETURNS TABLE (outcome text, current_revision bigint)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_outcome  text;
	v_revision bigint;
BEGIN
	SELECT s.outcome, s.current_revision INTO v_outcome, v_revision
	  FROM store.save_delivery_method(p_key, p_expected, p_name_pl, p_name_en, p_price, p_currency, p_free_from,
	                                  p_estimated_days, p_erp_ref, p_active, p_by, p_most) s;
	IF v_outcome = 'saved' AND p_expected IS NULL AND p_kind IS NOT NULL THEN
		INSERT INTO store.delivery_method_kinds (method_key, kind) VALUES (p_key, p_kind);
	END IF;
	RETURN QUERY SELECT v_outcome, v_revision;
END
$fn$;
"#;

const SAVE_SQL: &str = "SELECT outcome, current_revision \
  FROM store.save_delivery_method_with_vat($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)";

const ACTIVE_SQL: &str = "\
SELECT m.key, m.name_pl, m.name_en, m.price, m.currency, m.free_from, m.estimated_days, k.kind \
  FROM store.delivery_methods m LEFT JOIN store.delivery_method_kinds k ON k.method_key = m.key \
 WHERE m.active ORDER BY m.currency, m.price, m.key";

/// The word of a courier in the admin form. The table and the contract name a courier by leaving the kind out.
const COURIER: &str = "courier";

/// What a method delivers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Courier,
    Locker,
}

impl Kind {
    pub(crate) const ALL: [Kind; 2] = [Kind::Courier, Kind::Locker];

    pub(crate) fn word(self) -> &'static str {
        match self {
            Kind::Courier => COURIER,
            Kind::Locker => DELIVERY_KIND_LOCKER,
        }
    }

    pub(crate) fn of_word(word: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.word() == word)
    }

    /// The kind a table keeps, `None` for a word this version does not know.
    pub(crate) fn of_kept(kept: Option<&str>) -> Option<Kind> {
        kept.map_or(Some(Kind::Courier), Kind::of_word)
    }

    /// As the tables and the contract hold it.
    pub(crate) fn kept(self) -> Option<&'static str> {
        (self != Kind::Courier).then(|| self.word())
    }
}

pub(crate) type MethodRow = (String, String, String, i64, String, Option<i64>, i32, Option<String>);

/// `None` for a method of a kind this version does not know: it cannot be offered.
pub(crate) fn method_of(row: MethodRow) -> Option<DeliveryMethod> {
    let (key, name_pl, name_en, price, currency, free_from, days, kind) = row;
    let kind = Kind::of_kept(kind.as_deref())?;
    Some(DeliveryMethod {
        key,
        names: LocalText {
            pl: Some(name_pl),
            en: Some(name_en),
        },
        price,
        currency,
        free_from,
        estimated_days: days.max(0) as u32,
        kind: kind.kept().map(Into::into),
    })
}

/// All an operator sets on a method beside its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MethodSettings {
    pub(crate) name_pl: String,
    pub(crate) name_en: String,
    pub(crate) price: i64,
    pub(crate) currency: String,
    pub(crate) free_from: Option<i64>,
    pub(crate) estimated_days: i64,
    pub(crate) erp_ref: Option<String>,
    pub(crate) active: bool,
    /// In basis points; `None` is not known, 0 is known.
    pub(crate) vat_rate_bp: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MethodSaved {
    Saved,
    /// Another save came first; the method is as it left it, at this revision.
    Stale(u64),
    /// A method with the key exists already.
    Taken,
}

pub(crate) fn check_key(key: &str) -> Result<(), Error> {
    let allowed = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
    if key.is_empty() || key.len() > MAX_DELIVERY_KEY_BYTES || key.starts_with('-') || !key.bytes().all(allowed) {
        return Err(Error::invalid(format!(
            "the key must be 1..={MAX_DELIVERY_KEY_BYTES} lowercase letters, digits and hyphens, and not start with a hyphen"
        )));
    }
    Ok(())
}

fn check_range(what: &str, value: i64, min: i64, max: i64) -> Result<(), Error> {
    if !(min..=max).contains(&value) {
        return Err(Error::invalid(format!("{what} must be {min}..={max}")));
    }
    Ok(())
}

impl MethodSettings {
    /// Every setting that breaks a rule, by its column.
    pub(crate) fn problems(&self) -> BTreeMap<&'static str, String> {
        let checks = [
            (
                "name_pl",
                check_line("the name", &self.name_pl, MAX_DELIVERY_NAME_BYTES),
            ),
            (
                "name_en",
                check_line("the name", &self.name_en, MAX_DELIVERY_NAME_BYTES),
            ),
            ("price", check_range("the price", self.price, 0, MAX_PRICE)),
            ("currency", check_currency(&self.currency)),
            (
                "free_from",
                self.free_from
                    .map_or(Ok(()), |from| check_range("the amount", from, 1, MAX_PRICE)),
            ),
            (
                "estimated_days",
                check_range("the days", self.estimated_days, 0, MAX_DELIVERY_DAYS.into()),
            ),
            (
                "erp_ref",
                match &self.erp_ref {
                    Some(r) => check_line("the ERP product", r, MAX_EXTERNAL_REF_BYTES),
                    None if self.active && self.price > 0 => Err(Error::invalid(
                        "a method with a price needs an ERP product before it is switched on",
                    )),
                    None => Ok(()),
                },
            ),
            (
                "vat_rate_bp",
                self.vat_rate_bp.map_or(Ok(()), |rate| {
                    check_range("the VAT rate", rate, 0, MAX_VAT_RATE_BP.into())
                }),
            ),
        ];
        let broken = checks
            .into_iter()
            .filter_map(|(column, c)| Some((column, c.err()?.msg)));
        broken.collect()
    }
}

impl Service {
    pub(crate) async fn add_delivery_method(
        &self,
        key: &str,
        kind: Kind,
        settings: &MethodSettings,
        operator: &str,
    ) -> Result<MethodSaved, Error> {
        self.write_delivery_method(key, None, kind, settings, operator).await
    }

    /// Replaces the settings of the method `key` if it is still at the revision `expected`; without one
    /// it adds a courier.
    pub(crate) async fn save_delivery_method(
        &self,
        key: &str,
        expected: Option<u64>,
        settings: &MethodSettings,
        operator: &str,
    ) -> Result<MethodSaved, Error> {
        self.write_delivery_method(key, expected, Kind::Courier, settings, operator)
            .await
    }

    /// `kind` is that of a new method; with `expected` it is not read.
    async fn write_delivery_method(
        &self,
        key: &str,
        expected: Option<u64>,
        kind: Kind,
        settings: &MethodSettings,
        operator: &str,
    ) -> Result<MethodSaved, Error> {
        check_key(key)?;
        if let Some((column, problem)) = settings.problems().into_iter().next() {
            return Err(Error::invalid(format!("{column}: {problem}")));
        }
        let out_of_range = |_| Error::invalid("the revision is out of range");
        let expected = expected.map(i64::try_from).transpose().map_err(out_of_range)?;
        let (outcome, revision): (String, i64) = sqlx::query_as(SAVE_SQL)
            .bind(key)
            .bind(expected)
            .bind(kind.kept())
            .bind(&settings.name_pl)
            .bind(&settings.name_en)
            .bind(settings.price)
            .bind(&settings.currency)
            .bind(settings.free_from)
            .bind(settings.estimated_days as i32)
            .bind(&settings.erp_ref)
            .bind(settings.active)
            .bind(operator)
            .bind(MAX_DELIVERY_METHODS as i64)
            .bind(settings.vat_rate_bp.map(|rate| rate as i32))
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "saved" => Ok(MethodSaved::Saved),
            "stale" => Ok(MethodSaved::Stale(revision.max(0) as u64)),
            "taken" => Ok(MethodSaved::Taken),
            "full" => Err(Error::conflict(format!(
                "the store holds at most {MAX_DELIVERY_METHODS} delivery methods; reuse one that is off"
            ))),
            _ => Err(Error::not_found("no such delivery method")),
        }
    }

    pub(crate) async fn list_delivery_methods(&self) -> Result<Vec<DeliveryMethod>, Error> {
        let rows: Vec<MethodRow> = sqlx::query_as(ACTIVE_SQL)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(rows.into_iter().filter_map(method_of).collect())
    }
}

#[cfg(test)]
#[path = "delivery_kind_tests.rs"]
mod kind_tests;

#[cfg(test)]
#[path = "delivery_tests.rs"]
pub(crate) mod tests;
