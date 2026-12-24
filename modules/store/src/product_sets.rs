//! The product sets an operator keeps: the tables, the one statement that saves a set, and the sets in
//! force for a cart.

use std::collections::{BTreeMap, HashMap};

use opsapi::Error;
use serde::Deserialize;

use crate::catalog::is_uuid_text;
use crate::code_with_sets::CodeWithSets;
use crate::families::check_line;
use crate::rfc3339::is_rfc3339;
use crate::service::{internal, Service};
use crate::set_rule::ProductSet;

pub(crate) const SET_PERCENTS: std::ops::RangeInclusive<i64> = 1..=50;
pub(crate) const SET_PARTS: std::ops::RangeInclusive<usize> = 2..=5;
pub(crate) const MAX_SET_NAME_BYTES: usize = 80;
pub(crate) const MAX_SET_TEXT_BYTES: usize = 300;
/// In all parts together.
pub(crate) const MAX_SET_PRODUCTS: usize = 500;

/// A set is switched off, never deleted: an order keeps its id. `parts` says how many parts it has, and
/// `product_set_products` which products fill each, from part 1. The products have no foreign key, whose
/// check would lock their rows in a save.
pub(crate) const PRODUCT_SET_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.product_sets (
	id         text        CONSTRAINT product_sets_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	name_pl    text        NOT NULL CHECK (octet_length(name_pl) BETWEEN 1 AND 80),
	name_en    text        NOT NULL CHECK (octet_length(name_en) BETWEEN 1 AND 80),
	text_pl    text        NOT NULL CHECK (octet_length(text_pl) BETWEEN 1 AND 300),
	text_en    text        NOT NULL CHECK (octet_length(text_en) BETWEEN 1 AND 300),
	percent    integer     NOT NULL CHECK (percent BETWEEN 1 AND 50),
	parts      integer     NOT NULL CHECK (parts BETWEEN 2 AND 5),
	starts_at  timestamptz,
	ends_at    timestamptz,
	active     boolean     NOT NULL,
	revision   bigint      NOT NULL DEFAULT 1,
	created_at timestamptz NOT NULL DEFAULT now(),
	updated_by text        NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT product_sets_window_check CHECK (starts_at IS NULL OR ends_at IS NULL OR starts_at < ends_at)
);

CREATE TABLE IF NOT EXISTS store.product_set_products (
	set_id     text    NOT NULL REFERENCES store.product_sets (id),
	product_id text    NOT NULL,
	part       integer NOT NULL CHECK (part BETWEEN 1 AND 5),
	CONSTRAINT product_set_products_pkey PRIMARY KEY (set_id, product_id)
);
"#;

/// Without `p_id` it adds a set, with it the set is replaced if it is still at `p_expected`. `p_part_of`
/// is the part of the product at the same position of `p_products`.
pub(crate) const PRODUCT_SET_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.save_product_set(
	p_id text, p_expected bigint, p_name_pl text, p_name_en text, p_text_pl text, p_text_en text,
	p_percent integer, p_starts_at timestamptz, p_ends_at timestamptz, p_parts integer, p_part_of integer[],
	p_products text[], p_active boolean, p_by text
) RETURNS TABLE (outcome text, saved_id text, current_revision bigint, unknown_product text)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_id       text;
	v_revision bigint;
	v_unknown  text;
BEGIN
	-- The set's row is locked before anything else is read, and no product row is.
	IF p_id IS NOT NULL THEN
		SELECT s.revision INTO v_revision FROM store.product_sets s WHERE s.id = p_id FOR NO KEY UPDATE;
		IF v_revision IS DISTINCT FROM p_expected OR v_revision IS NULL THEN
			RETURN QUERY SELECT CASE WHEN v_revision IS NULL THEN 'unknown' ELSE 'stale' END, p_id,
			                    COALESCE(v_revision, 0), NULL::text;
			RETURN;
		END IF;
	END IF;
	IF p_starts_at >= p_ends_at THEN
		RETURN QUERY SELECT 'window'::text, p_id, 0::bigint, NULL::text;
		RETURN;
	END IF;
	SELECT u.id INTO v_unknown FROM unnest(p_products) AS u(id)
	 WHERE NOT EXISTS (SELECT 1 FROM store.products p WHERE p.id = u.id) ORDER BY u.id LIMIT 1;
	IF v_unknown IS NOT NULL THEN
		RETURN QUERY SELECT 'no_product'::text, p_id, 0::bigint, v_unknown;
		RETURN;
	END IF;

	IF p_id IS NULL THEN
		INSERT INTO store.product_sets AS s
		       (name_pl, name_en, text_pl, text_en, percent, parts, starts_at, ends_at, active, updated_by)
		VALUES (p_name_pl, p_name_en, p_text_pl, p_text_en, p_percent, p_parts, p_starts_at, p_ends_at,
		        p_active, p_by)
		RETURNING s.id, s.revision INTO v_id, v_revision;
	ELSE
		UPDATE store.product_sets s
		   SET name_pl = p_name_pl, name_en = p_name_en, text_pl = p_text_pl, text_en = p_text_en,
		       percent = p_percent, parts = p_parts, starts_at = p_starts_at, ends_at = p_ends_at,
		       active = p_active, revision = s.revision + 1, updated_by = p_by, updated_at = now()
		 WHERE s.id = p_id
		RETURNING s.id, s.revision INTO v_id, v_revision;
		DELETE FROM store.product_set_products n WHERE n.set_id = v_id AND n.product_id <> ALL (p_products);
	END IF;
	INSERT INTO store.product_set_products AS n (set_id, product_id, part)
	SELECT DISTINCT v_id, u.id, u.part FROM unnest(p_products, p_part_of) AS u(id, part)
	ON CONFLICT ON CONSTRAINT product_set_products_pkey DO UPDATE SET part = EXCLUDED.part
	 WHERE n.part <> EXCLUDED.part;
	RETURN QUERY SELECT 'saved'::text, v_id, v_revision, NULL::text;
END
$fn$;

-- A new set has no key of its own, so its Polish name is the key of an add: a form sent again adds nothing.
CREATE OR REPLACE FUNCTION store.add_product_set(
	p_name_pl text, p_name_en text, p_text_pl text, p_text_en text, p_percent integer, p_starts_at timestamptz,
	p_ends_at timestamptz, p_parts integer, p_part_of integer[], p_products text[], p_active boolean, p_by text
) RETURNS TABLE (outcome text, saved_id text, current_revision bigint, unknown_product text)
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM pg_advisory_xact_lock(hashtextextended('store.product_sets.name:' || p_name_pl, 0));
	IF EXISTS (SELECT 1 FROM store.product_sets s WHERE s.name_pl = p_name_pl) THEN
		RETURN QUERY SELECT 'taken'::text, NULL::text, 0::bigint, NULL::text;
		RETURN;
	END IF;
	RETURN QUERY SELECT * FROM store.save_product_set(NULL, NULL, p_name_pl, p_name_en, p_text_pl, p_text_en,
		p_percent, p_starts_at, p_ends_at, p_parts, p_part_of, p_products, p_active, p_by);
END
$fn$;
"#;

const ADD_SQL: &str = "SELECT outcome, saved_id, current_revision, unknown_product \
  FROM store.add_product_set($1, $2, $3, $4, $5, $6::timestamptz, $7::timestamptz, $8, $9, $10, $11, $12)";

const SAVE_SQL: &str = "SELECT outcome, saved_id, current_revision, unknown_product \
  FROM store.save_product_set($1, $2, $3, $4, $5, $6, $7, $8::timestamptz, $9::timestamptz, $10, $11, $12, $13, $14)";

/// Whether `store.product_sets s` is on and inside its window, at the time of the statement.
macro_rules! set_is_on {
    () => {
        "(s.active AND statement_timestamp() >= COALESCE(s.starts_at, '-infinity') \
          AND statement_timestamp() < COALESCE(s.ends_at, 'infinity'))"
    };
}
pub(crate) use set_is_on;

/// One JSON value: the setting of a code with sets, whether or not a set is in force, and the sets in force
/// that have a product of `$1` for every part, each with those products alone. Its time is that of the
/// statement, not of a transaction that waited for locks before it. [`InForceJson`] reads it.
macro_rules! in_force {
    () => {
        concat!(
            "json_build_object( \
               'word', (SELECT w.word FROM store.code_with_sets w), \
               'sets', (SELECT COALESCE(json_agg(f), '[]') FROM ( \
                 SELECT s.id, s.name_pl, s.name_en, s.percent, \
                        array_agg(n.part ORDER BY n.part, n.product_id) AS part_of, \
                        array_agg(n.product_id ORDER BY n.part, n.product_id) AS products \
                   FROM store.product_set_products n JOIN store.product_sets s ON s.id = n.set_id \
                  WHERE n.product_id = ANY ($1) AND ",
            $crate::product_sets::set_is_on!(),
            " GROUP BY s.id HAVING count(DISTINCT n.part) = s.parts) f))"
        )
    };
}
pub(crate) use in_force;

/// All an operator sets on a set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SetSettings {
    pub(crate) name_pl: String,
    pub(crate) name_en: String,
    pub(crate) text_pl: String,
    pub(crate) text_en: String,
    pub(crate) percent: i64,
    pub(crate) starts_at: Option<String>,
    pub(crate) ends_at: Option<String>,
    /// For each part the ids of the products that fill it.
    pub(crate) parts: Vec<Vec<String>>,
    pub(crate) active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SetSaved {
    /// The set's id.
    Saved(String),
    /// Another save came first; the set is as it left it, at this revision.
    Stale(u64),
    /// Only of an add: a set with this Polish name exists.
    Taken,
}

/// The one row both save functions answer.
type SaveRow = (String, Option<String>, i64, Option<String>);

fn saved_of((outcome, id, revision, unknown): SaveRow) -> Result<SetSaved, Error> {
    match outcome.as_str() {
        "saved" => Ok(SetSaved::Saved(id.ok_or_else(|| internal("a saved set has no id"))?)),
        "stale" => Ok(SetSaved::Stale(revision.max(0) as u64)),
        "taken" => Ok(SetSaved::Taken),
        "window" => Err(Error::invalid("ends_at: the end must be after the start")),
        "no_product" => Err(Error::invalid(format!(
            "parts: no such product {}",
            unknown.unwrap_or_default()
        ))),
        _ => Err(Error::not_found("no such set")),
    }
}

impl SetSettings {
    /// Every setting that breaks a rule, by its field.
    pub(crate) fn problems(&self) -> BTreeMap<&'static str, String> {
        let mut broken = BTreeMap::new();
        for (field, what, value, most) in [
            ("name_pl", "the name", &self.name_pl, MAX_SET_NAME_BYTES),
            ("name_en", "the name", &self.name_en, MAX_SET_NAME_BYTES),
            ("text_pl", "the text", &self.text_pl, MAX_SET_TEXT_BYTES),
            ("text_en", "the text", &self.text_en, MAX_SET_TEXT_BYTES),
        ] {
            if let Err(e) = check_line(what, value, most) {
                broken.insert(field, e.msg);
            }
        }
        if !SET_PERCENTS.contains(&self.percent) {
            let (least, most) = (SET_PERCENTS.start(), SET_PERCENTS.end());
            broken.insert("percent", format!("the percentage must be {least}..={most}"));
        }
        for (field, bound) in [("starts_at", &self.starts_at), ("ends_at", &self.ends_at)] {
            if bound.as_deref().is_some_and(|b| !is_rfc3339(b)) {
                broken.insert(field, "the time must be an RFC 3339 timestamp".into());
            }
        }
        if let Some(problem) = self.parts_problem() {
            broken.insert("parts", problem);
        }
        broken
    }

    /// The first broken rule, as a save answers it.
    fn check(&self) -> Result<(), Error> {
        match self.problems().into_iter().next() {
            Some((field, problem)) => Err(Error::invalid(format!("{field}: {problem}"))),
            None => Ok(()),
        }
    }

    fn parts_problem(&self) -> Option<String> {
        if !SET_PARTS.contains(&self.parts.len()) {
            let (least, most) = (SET_PARTS.start(), SET_PARTS.end());
            return Some(format!("a set has {least}..={most} parts"));
        }
        if self.parts.iter().any(Vec::is_empty) {
            return Some("every part names at least one product".into());
        }
        if self.parts.iter().map(Vec::len).sum::<usize>() > MAX_SET_PRODUCTS {
            return Some(format!("a set names at most {MAX_SET_PRODUCTS} products"));
        }
        let mut part_of = HashMap::new();
        for (part, id) in self.numbered() {
            if !is_uuid_text(id) {
                return Some("a product is named by its id".into());
            }
            if *part_of.entry(id).or_insert(part) != part {
                return Some(format!("the product {id} is in two parts"));
            }
        }
        None
    }

    /// Every product with its part, counted from 1.
    fn numbered(&self) -> impl Iterator<Item = (i32, &str)> {
        (1..)
            .zip(&self.parts)
            .flat_map(|(part, ids)| ids.iter().map(move |id| (part, id.as_str())))
    }
}

/// What [`in_force`] answers.
#[derive(Clone, Deserialize)]
pub(crate) struct InForceJson {
    word: Option<String>,
    sets: Vec<SetRow>,
}

/// The sets that count for a cart now, and what a code does beside them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InForce {
    pub(crate) sets: Vec<ProductSet>,
    pub(crate) with_code: CodeWithSets,
}

impl TryFrom<InForceJson> for InForce {
    type Error = Error;

    fn try_from(read: InForceJson) -> Result<Self, Error> {
        Ok(InForce {
            with_code: CodeWithSets::of_stored(read.word.as_deref())?,
            sets: read.sets.into_iter().map(ProductSet::from).collect(),
        })
    }
}

#[derive(Clone, Deserialize)]
struct SetRow {
    id: String,
    name_pl: String,
    name_en: String,
    percent: i32,
    part_of: Vec<i32>,
    products: Vec<String>,
}

impl From<SetRow> for ProductSet {
    fn from(row: SetRow) -> Self {
        let mut parts: BTreeMap<i32, Vec<String>> = BTreeMap::new();
        for (part, id) in row.part_of.into_iter().zip(row.products) {
            parts.entry(part).or_default().push(id);
        }
        ProductSet {
            id: row.id,
            name_pl: row.name_pl,
            name_en: row.name_en,
            percent: row.percent,
            parts: parts.into_values().collect(),
        }
    }
}

impl Service {
    /// Adds a set unless one has its Polish name: the operator's add, safe to send again.
    pub(crate) async fn add_product_set(&self, settings: &SetSettings, operator: &str) -> Result<SetSaved, Error> {
        settings.check()?;
        let (part_of, products): (Vec<i32>, Vec<&str>) = settings.numbered().unzip();
        let row: SaveRow = sqlx::query_as(ADD_SQL)
            .bind(&settings.name_pl)
            .bind(&settings.name_en)
            .bind(&settings.text_pl)
            .bind(&settings.text_en)
            .bind(settings.percent as i32)
            .bind(&settings.starts_at)
            .bind(&settings.ends_at)
            .bind(settings.parts.len() as i32)
            .bind(part_of)
            .bind(products)
            .bind(settings.active)
            .bind(operator)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        saved_of(row)
    }

    /// Adds a set when `existing` is `None`, else replaces the settings of the set with that id if it is
    /// still at that revision.
    pub(crate) async fn save_product_set(
        &self,
        existing: Option<(&str, u64)>,
        settings: &SetSettings,
        operator: &str,
    ) -> Result<SetSaved, Error> {
        settings.check()?;
        let out_of_range = |_| Error::invalid("the revision is out of range");
        let expected = existing.map(|(_, revision)| i64::try_from(revision));
        let expected = expected.transpose().map_err(out_of_range)?;
        let (part_of, products): (Vec<i32>, Vec<&str>) = settings.numbered().unzip();
        let row: SaveRow = sqlx::query_as(SAVE_SQL)
            .bind(existing.map(|(id, _)| id))
            .bind(expected)
            .bind(&settings.name_pl)
            .bind(&settings.name_en)
            .bind(&settings.text_pl)
            .bind(&settings.text_en)
            .bind(settings.percent as i32)
            .bind(&settings.starts_at)
            .bind(&settings.ends_at)
            .bind(settings.parts.len() as i32)
            .bind(part_of)
            .bind(products)
            .bind(settings.active)
            .bind(operator)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        saved_of(row)
    }
}

#[cfg(test)]
#[path = "product_sets_tests.rs"]
pub(crate) mod tests;
