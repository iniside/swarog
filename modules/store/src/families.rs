use std::collections::{BTreeMap, HashMap, HashSet};

use opsapi::Error;
use serde::Serialize;
use sqlx::PgConnection;
use storeapi::{
    AxisValue, LocalText, ProductDecl, MAX_AXIS_BYTES, MAX_AXIS_LABEL_BYTES, MAX_AXIS_VALUE_BYTES,
    MAX_CATEGORY_NAME_BYTES, MAX_CATEGORY_REF_BYTES, MAX_FAMILY_VARIANTS, MAX_GROUP_NAME_BYTES, MAX_GROUP_REF_BYTES,
    MAX_LOCAL_DESCRIPTION_BYTES, MAX_LOCAL_TITLE_BYTES, MAX_PRODUCT_AXES, MAX_VAT_RATE_BP,
};

use crate::service::internal;

/// The text caps live in `check_decl` alone: a CHECK here could not be raised on a live table.
pub(crate) const FAMILY_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.families (
	id         text        CONSTRAINT families_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	source     text        NOT NULL,
	reference  text        NOT NULL,
	name       text        NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now(),
	updated_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT families_source_ref_key UNIQUE (source, reference)
);

CREATE TABLE IF NOT EXISTS store.family_members (
	product_id  text        CONSTRAINT family_members_pkey PRIMARY KEY REFERENCES store.products (id),
	family_id   text        NOT NULL REFERENCES store.families (id),
	axis_key    text        NOT NULL,
	axes        jsonb       NOT NULL,
	declared_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT family_members_axes_key UNIQUE (family_id, axis_key)
);

CREATE TABLE IF NOT EXISTS store.categories (
	id         text        CONSTRAINT categories_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	source     text        NOT NULL,
	reference  text        NOT NULL,
	name_pl    text,
	name_en    text,
	created_at timestamptz NOT NULL DEFAULT now(),
	updated_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT categories_source_ref_key UNIQUE (source, reference)
);

CREATE TABLE IF NOT EXISTS store.product_details (
	product_id     text        CONSTRAINT product_details_pkey PRIMARY KEY REFERENCES store.products (id),
	category_id    text        REFERENCES store.categories (id),
	vat_rate_bp    integer,
	title_pl       text,
	title_en       text,
	description_pl text,
	description_en text,
	updated_at     timestamptz NOT NULL DEFAULT now()
);
"#;

pub(crate) const FAMILY_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.declare_families(
	p_source text, p_families jsonb, p_categories jsonb, p_products jsonb, p_max_variants integer
) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_products text[];
BEGIN
	-- Displacing a member writes a row of a product this call did not lock, so two calls of one
	-- source could deadlock on member rows without this.
	PERFORM pg_advisory_xact_lock(hashtextextended('store.families:' || p_source, 0));

	INSERT INTO store.categories AS cur (source, reference, name_pl, name_en)
	SELECT p_source, i.reference, i.name_pl, i.name_en
	  FROM jsonb_to_recordset(p_categories) AS i(reference text, name_pl text, name_en text)
	ON CONFLICT (source, reference) DO UPDATE
	   SET name_pl = EXCLUDED.name_pl, name_en = EXCLUDED.name_en, updated_at = now()
	 WHERE (cur.name_pl, cur.name_en) IS DISTINCT FROM (EXCLUDED.name_pl, EXCLUDED.name_en);

	INSERT INTO store.families AS cur (source, reference, name)
	SELECT p_source, i.reference, i.name
	  FROM jsonb_to_recordset(p_families) AS i(reference text, name text)
	ON CONFLICT (source, reference) DO UPDATE SET name = EXCLUDED.name, updated_at = now()
	 WHERE cur.name IS DISTINCT FROM EXCLUDED.name;

	SELECT array_agg(p.id) INTO v_products
	  FROM jsonb_to_recordset(p_products) AS i(external_ref text)
	  JOIN store.products p ON p.source = p_source AND p.external_ref = i.external_ref;

	DELETE FROM store.product_details d
	 USING jsonb_to_recordset(p_products) AS i(external_ref text, has_details boolean), store.products p
	 WHERE NOT i.has_details AND p.source = p_source AND p.external_ref = i.external_ref AND d.product_id = p.id;

	INSERT INTO store.product_details AS cur
	       (product_id, category_id, vat_rate_bp, title_pl, title_en, description_pl, description_en)
	SELECT p.id, c.id, i.vat_rate_bp, i.title_pl, i.title_en, i.description_pl, i.description_en
	  FROM jsonb_to_recordset(p_products) AS i(external_ref text, has_details boolean, category text,
	       vat_rate_bp integer, title_pl text, title_en text, description_pl text, description_en text)
	  JOIN store.products p ON p.source = p_source AND p.external_ref = i.external_ref
	  LEFT JOIN store.categories c ON c.source = p_source AND c.reference = i.category
	 WHERE i.has_details
	ON CONFLICT (product_id) DO UPDATE
	   SET category_id = EXCLUDED.category_id, vat_rate_bp = EXCLUDED.vat_rate_bp,
	       title_pl = EXCLUDED.title_pl, title_en = EXCLUDED.title_en,
	       description_pl = EXCLUDED.description_pl, description_en = EXCLUDED.description_en, updated_at = now();

	-- Every membership that changes goes before any is written, so products may swap axis values.
	DELETE FROM store.family_members m
	 USING (SELECT p.id AS product_id, f.id AS family_id, i.axis_key
	          FROM jsonb_to_recordset(p_products) AS i(external_ref text, family text, axis_key text)
	          JOIN store.products p ON p.source = p_source AND p.external_ref = i.external_ref
	          LEFT JOIN store.families f ON f.source = p_source AND f.reference = i.family) d
	 WHERE m.product_id = d.product_id
	   AND (m.family_id, m.axis_key) IS DISTINCT FROM (d.family_id, d.axis_key);

	DELETE FROM store.family_members m
	 USING jsonb_to_recordset(p_products) AS i(family text, axis_key text), store.families f
	 WHERE f.source = p_source AND f.reference = i.family
	   AND m.family_id = f.id AND m.axis_key = i.axis_key AND m.product_id <> ALL (v_products);

	INSERT INTO store.family_members AS cur (product_id, family_id, axis_key, axes)
	SELECT p.id, f.id, i.axis_key, i.axes
	  FROM jsonb_to_recordset(p_products) AS i(external_ref text, family text, axis_key text, axes jsonb)
	  JOIN store.products p ON p.source = p_source AND p.external_ref = i.external_ref
	  JOIN store.families f ON f.source = p_source AND f.reference = i.family
	ON CONFLICT (product_id) DO UPDATE SET axes = EXCLUDED.axes, declared_at = now();

	DELETE FROM store.family_members m
	 USING (SELECT x.product_id,
	               row_number() OVER (PARTITION BY x.family_id
	                                  ORDER BY x.product_id = ANY (v_products) DESC, p.retired_at IS NULL DESC,
	                                           x.declared_at DESC, x.product_id) AS place
	          FROM jsonb_to_recordset(p_families) AS i(reference text)
	          JOIN store.families f ON f.source = p_source AND f.reference = i.reference
	          JOIN store.family_members x ON x.family_id = f.id
	          JOIN store.products p ON p.id = x.product_id) r
	 WHERE r.place > p_max_variants AND m.product_id = r.product_id;

	PERFORM store.record_prices(v_products);
END
$fn$;
"#;

const DECLARE_SQL: &str =
    "SELECT store.declare_families($1, $2::text::jsonb, $3::text::jsonb, $4::text::jsonb, $5::integer)";

#[derive(Serialize)]
struct FamilyRow<'a> {
    reference: &'a str,
    name: &'a str,
}

#[derive(Serialize)]
struct CategoryRow<'a> {
    reference: &'a str,
    name_pl: Option<&'a str>,
    name_en: Option<&'a str>,
}

#[derive(Serialize)]
struct ProductRow<'a> {
    external_ref: &'a str,
    family: Option<&'a str>,
    axis_key: Option<String>,
    axes: &'a [AxisValue],
    has_details: bool,
    category: Option<&'a str>,
    vat_rate_bp: Option<u32>,
    title_pl: Option<&'a str>,
    title_en: Option<&'a str>,
    description_pl: Option<&'a str>,
    description_en: Option<&'a str>,
}

/// One spelling per set of axis values, whatever their order.
fn axis_key(axes: &[AxisValue]) -> String {
    let sorted: BTreeMap<&str, &str> = axes.iter().map(|a| (a.axis.as_str(), a.value.as_str())).collect();
    serde_json::json!(sorted.into_iter().collect::<Vec<_>>()).to_string()
}

fn check_len(what: &str, value: &str, cap: usize) -> Result<(), Error> {
    if value.is_empty() || value.len() > cap {
        return Err(Error::invalid(format!("{what} must be 1..={cap} bytes")));
    }
    Ok(())
}

pub(crate) fn check_line(what: &str, value: &str, cap: usize) -> Result<(), Error> {
    check_len(what, value, cap)?;
    if value.chars().any(char::is_control) {
        return Err(Error::invalid(format!("{what} must not contain a control character")));
    }
    Ok(())
}

pub(crate) fn check_text(what: &str, value: &str, cap: usize) -> Result<(), Error> {
    check_len(what, value, cap)?;
    if value.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(Error::invalid(format!(
            "{what} must not contain a control character other than newline and tab"
        )));
    }
    Ok(())
}

pub(crate) fn each_language(
    text: &LocalText,
    what: &str,
    cap: usize,
    check: fn(&str, &str, usize) -> Result<(), Error>,
) -> Result<(), Error> {
    [&text.pl, &text.en]
        .into_iter()
        .flatten()
        .try_for_each(|t| check(what, t, cap))
}

fn check_decl(d: &ProductDecl) -> Result<(), Error> {
    if let Some(g) = &d.group {
        check_line("group reference", &g.reference, MAX_GROUP_REF_BYTES)?;
        check_line("group name", &g.name, MAX_GROUP_NAME_BYTES)?;
    } else if !d.axes.is_empty() {
        return Err(Error::invalid("axes need a group"));
    }
    if d.axes.len() > MAX_PRODUCT_AXES {
        return Err(Error::invalid(format!("at most {MAX_PRODUCT_AXES} axes per product")));
    }
    let mut seen = HashSet::new();
    for a in &d.axes {
        check_line("axis", &a.axis, MAX_AXIS_BYTES)?;
        check_line("axis value", &a.value, MAX_AXIS_VALUE_BYTES)?;
        each_language(&a.axis_label, "axis label", MAX_AXIS_LABEL_BYTES, check_line)?;
        each_language(&a.value_label, "axis value label", MAX_AXIS_LABEL_BYTES, check_line)?;
        if !seen.insert(a.axis.as_str()) {
            return Err(Error::invalid(format!("axis {:?} appears twice", a.axis)));
        }
    }
    if let Some(c) = &d.category {
        check_line("category reference", &c.reference, MAX_CATEGORY_REF_BYTES)?;
        each_language(&c.name, "category name", MAX_CATEGORY_NAME_BYTES, check_line)?;
    }
    if d.vat_rate_bp.is_some_and(|r| r > MAX_VAT_RATE_BP) {
        return Err(Error::invalid(format!("vat_rate_bp must be 0..={MAX_VAT_RATE_BP}")));
    }
    each_language(&d.texts.title, "texts title", MAX_LOCAL_TITLE_BYTES, check_line)?;
    each_language(
        &d.texts.description,
        "texts description",
        MAX_LOCAL_DESCRIPTION_BYTES,
        check_text,
    )
}

/// The family half of `check_decls`: each product's fields, then the variants of each group.
pub(crate) fn check_families(decls: &[ProductDecl]) -> Result<(), Error> {
    let mut variants: HashMap<&str, HashSet<String>> = HashMap::new();
    for d in decls {
        check_decl(d)?;
        let Some(g) = &d.group else { continue };
        let taken = variants.entry(&g.reference).or_default();
        if !taken.insert(axis_key(&d.axes)) {
            return Err(Error::invalid(format!(
                "external_ref {:?} repeats the axis values of another product of group {:?}",
                d.external_ref, g.reference
            )));
        }
        if taken.len() > MAX_FAMILY_VARIANTS {
            return Err(Error::invalid(format!(
                "at most {MAX_FAMILY_VARIANTS} products per group ({:?})",
                g.reference
            )));
        }
    }
    Ok(())
}

/// Writes the families, categories, axis values and texts of `decls`, whose products the
/// caller's transaction has already upserted.
pub(crate) async fn declare(tx: &mut PgConnection, source: &str, decls: &[ProductDecl]) -> Result<(), Error> {
    let families: BTreeMap<&str, FamilyRow> = decls
        .iter()
        .filter_map(|d| d.group.as_ref())
        .map(|g| {
            let row = FamilyRow {
                reference: &g.reference,
                name: &g.name,
            };
            (g.reference.as_str(), row)
        })
        .collect();
    let categories: BTreeMap<&str, CategoryRow> = decls
        .iter()
        .filter_map(|d| d.category.as_ref())
        .map(|c| {
            let row = CategoryRow {
                reference: &c.reference,
                name_pl: c.name.pl.as_deref(),
                name_en: c.name.en.as_deref(),
            };
            (c.reference.as_str(), row)
        })
        .collect();
    let products: Vec<ProductRow> = decls
        .iter()
        .map(|d| ProductRow {
            external_ref: &d.external_ref,
            family: d.group.as_ref().map(|g| g.reference.as_str()),
            axis_key: d.group.as_ref().map(|_| axis_key(&d.axes)),
            axes: &d.axes,
            has_details: d.category.is_some() || d.vat_rate_bp.is_some() || !d.texts.is_empty(),
            category: d.category.as_ref().map(|c| c.reference.as_str()),
            vat_rate_bp: d.vat_rate_bp,
            title_pl: d.texts.title.pl.as_deref(),
            title_en: d.texts.title.en.as_deref(),
            description_pl: d.texts.description.pl.as_deref(),
            description_en: d.texts.description.en.as_deref(),
        })
        .collect();
    sqlx::query(DECLARE_SQL)
        .bind(source)
        .bind(serde_json::to_string(&families.into_values().collect::<Vec<_>>()).map_err(internal)?)
        .bind(serde_json::to_string(&categories.into_values().collect::<Vec<_>>()).map_err(internal)?)
        .bind(serde_json::to_string(&products).map_err(internal)?)
        .bind(MAX_FAMILY_VARIANTS as i32)
        .execute(tx)
        .await
        .map_err(internal)?;
    Ok(())
}
