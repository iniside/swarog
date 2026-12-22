//! The shop's own words for a family, written by an operator and never by a feed: the table, the
//! one statement that saves them, and the SQL fragments every read shows them through.

use std::collections::BTreeMap;

use opsapi::Error;
use sqlx::postgres::PgRow;
use sqlx::Row;
use storeapi::{LocalText, Spec, MAX_LOCAL_TITLE_BYTES};

use crate::families::{check_line, check_text};
use crate::service::{internal, Service};

pub(crate) const MAX_TAGLINE_BYTES: usize = 200;
pub(crate) const MAX_BADGE_BYTES: usize = 40;
pub(crate) const MAX_LONG_TEXT_BYTES: usize = 4000;
pub(crate) const MAX_TAGS: usize = 12;
pub(crate) const MAX_TAG_BYTES: usize = 40;
pub(crate) const MAX_SPECS: usize = 24;
pub(crate) const MAX_SPEC_LABEL_BYTES: usize = 60;
pub(crate) const MAX_SPEC_VALUE_BYTES: usize = 120;

/// `subject_id` is a family's id or that of a product standing alone, whose row waits while the
/// product is in a group. A row is emptied, never deleted, so a `revision` never repeats.
/// `declined` holds, as `product:revision`, the members' texts the family could show when an
/// operator saved it: once the family's own are emptied, those do not come back.
pub(crate) const SHOP_TEXTS_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.shop_texts (
	subject_id     text        CONSTRAINT shop_texts_pkey PRIMARY KEY,
	name_pl        text,
	name_en        text,
	tagline_pl     text,
	tagline_en     text,
	description_pl text,
	description_en text,
	care_pl        text,
	care_en        text,
	badge_pl       text,
	badge_en       text,
	tags           jsonb,
	specs          jsonb,
	filled         boolean     GENERATED ALWAYS AS (num_nonnulls(name_pl, name_en, tagline_pl, tagline_en,
	               description_pl, description_en, care_pl, care_en, badge_pl, badge_en, tags, specs) > 0) STORED,
	declined       text[]      NOT NULL DEFAULT '{}',
	revision       bigint      NOT NULL DEFAULT 0,
	updated_by     text        NOT NULL,
	updated_at     timestamptz NOT NULL DEFAULT now()
);
"#;

/// Whether the product of the offer `o` lends its texts to its family: its sale has started and it is
/// not switched off. Retiring a product leaves its offer as it was, so it settles nothing here.
macro_rules! lends_texts {
    () => {
        "(o.active AND (o.available_from IS NULL OR o.available_from <= now()))"
    };
}

pub(crate) const SHOP_TEXTS_FUNCTIONS_DDL: &str = concat!(
    r#"
CREATE OR REPLACE FUNCTION store.save_shop_texts(
	p_id text, p_expected bigint, p_texts jsonb, p_by text
) RETURNS TABLE (outcome text, current_revision bigint)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_revision bigint;
BEGIN
	IF EXISTS (SELECT 1 FROM store.family_members m WHERE m.product_id = p_id) THEN
		RETURN QUERY SELECT 'member'::text, 0::bigint;
		RETURN;
	END IF;
	IF NOT EXISTS (SELECT 1 FROM store.families f WHERE f.id = p_id)
	   AND NOT EXISTS (SELECT 1 FROM store.products p WHERE p.id = p_id) THEN
		RETURN QUERY SELECT 'unknown'::text, 0::bigint;
		RETURN;
	END IF;

	-- Waits for a concurrent first save, whose revision the UPDATE then does not match.
	INSERT INTO store.shop_texts (subject_id, updated_by) VALUES (p_id, p_by) ON CONFLICT (subject_id) DO NOTHING;

	UPDATE store.shop_texts cur
	   SET name_pl = i.name_pl, name_en = i.name_en, tagline_pl = i.tagline_pl, tagline_en = i.tagline_en,
	       description_pl = i.description_pl, description_en = i.description_en,
	       care_pl = i.care_pl, care_en = i.care_en, badge_pl = i.badge_pl, badge_en = i.badge_en,
	       tags = i.tags, specs = i.specs,
	       declined = ARRAY(SELECT t.subject_id || ':' || t.revision
	                          FROM store.family_members m JOIN store.shop_texts t ON t.subject_id = m.product_id
	                          JOIN store.offers o ON o.product_id = m.product_id
	                         WHERE m.family_id = p_id AND t.filled
	                           AND (t.subject_id || ':' || t.revision = ANY (cur.declined) OR "#,
    lends_texts!(),
    r#")
	                         ORDER BY t.subject_id),
	       revision = cur.revision + 1, updated_by = p_by, updated_at = now()
	  FROM jsonb_to_record(p_texts) AS i(name_pl text, name_en text, tagline_pl text, tagline_en text,
	       description_pl text, description_en text, care_pl text, care_en text, badge_pl text, badge_en text,
	       tags jsonb, specs jsonb)
	 WHERE cur.subject_id = p_id AND cur.revision = p_expected
	RETURNING cur.revision INTO v_revision;
	IF v_revision IS NOT NULL THEN
		RETURN QUERY SELECT 'saved'::text, v_revision;
		RETURN;
	END IF;
	RETURN QUERY SELECT 'stale'::text, t.revision FROM store.shop_texts t WHERE t.subject_id = p_id;
END
$fn$;
"#
);

const SAVE_SQL: &str = "SELECT outcome, current_revision FROM store.save_shop_texts($1, $2, $3::text::jsonb, $4)";

/// The texts `t`, with the offers `o`, of the members `tm` of every family that it could show: none
/// while it has its own, and none an operator turned down.
macro_rules! member_texts {
    () => {
        "store.family_members tm JOIN store.shop_texts t ON t.subject_id = tm.product_id \
           JOIN store.offers o ON o.product_id = tm.product_id \
          WHERE t.filled \
            AND NOT EXISTS (SELECT 1 FROM store.shop_texts own WHERE own.subject_id = tm.family_id \
                  AND (own.filled OR t.subject_id || ':' || t.revision = ANY (own.declined))) "
    };
}

/// Joins, as `w`, the shop texts the family `k (id)` shows: its own, else those of the member with
/// the lowest product id that is goods, has some and lends them. The texts are read once for the statement: a
/// read per family would go through all of them again for each.
macro_rules! shop_texts_join {
    () => {
        concat!(
            "LEFT JOIN ( \
               SELECT t.subject_id AS shown_for, t.* FROM store.shop_texts t WHERE t.filled \
               UNION ALL \
               (SELECT DISTINCT ON (tm.family_id) tm.family_id, t.* FROM ",
            $crate::shop_texts::member_texts!(),
            "AND ",
            $crate::shop_texts::lends_texts!(),
            " AND EXISTS (SELECT 1 FROM store.products p WHERE p.id = tm.product_id AND ",
            $crate::delivery::is_goods!(),
            ") ORDER BY tm.family_id, t.subject_id) \
             ) w ON w.shown_for = k.id "
        )
    };
}

/// Joins, as `held`, the first member whose texts would show instead of `w` if it lent them, and how
/// many such members there are.
macro_rules! held_texts_join {
    () => {
        concat!(
            "LEFT JOIN LATERAL ( \
               SELECT t.subject_id, o.active, o.available_from, count(*) OVER () AS members FROM ",
            $crate::shop_texts::member_texts!(),
            "AND tm.family_id = f.id AND NOT ",
            $crate::shop_texts::lends_texts!(),
            " AND (w.subject_id IS NULL OR t.subject_id < w.subject_id) \
               ORDER BY t.subject_id LIMIT 1 \
             ) held ON true "
        )
    };
}

/// The name a family shows in one language (`"pl"`, `"en"`), over `w` of [`shop_texts_join`], `f` and
/// the `store.product_details d` of a product standing alone.
macro_rules! shown_name {
    ($lang:literal) => {
        concat!(
            "COALESCE(w.name_",
            $lang,
            ", CASE WHEN f.id IS NULL THEN d.title_",
            $lang,
            " END)"
        )
    };
}

/// What [`from_row`] reads beside the names; `k.whole` is whether the long texts are wanted.
macro_rules! shop_texts_columns {
    () => {
        "w.tagline_pl, w.tagline_en, w.badge_pl, w.badge_en, w.tags::text AS tags, \
         CASE WHEN k.whole THEN w.description_pl END AS shop_description_pl, \
         CASE WHEN k.whole THEN w.description_en END AS shop_description_en, \
         CASE WHEN k.whole THEN w.care_pl END AS care_pl, \
         CASE WHEN k.whole THEN w.care_en END AS care_en, \
         CASE WHEN k.whole THEN w.specs END::text AS specs"
    };
}

pub(crate) use {held_texts_join, lends_texts, member_texts, shop_texts_columns, shop_texts_join, shown_name};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShopTexts {
    pub(crate) names: LocalText,
    pub(crate) tagline: LocalText,
    pub(crate) description: LocalText,
    pub(crate) care: LocalText,
    pub(crate) badge: LocalText,
    pub(crate) tags: Vec<LocalText>,
    pub(crate) specs: Vec<Spec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Saved {
    Saved,
    /// Another save came first; the texts are as it left them, at this revision.
    Stale(u64),
}

/// The texts of a row that selects [`shop_texts_columns`], with the names from two columns of its own.
pub(crate) fn from_row(row: &PgRow, name_pl: &str, name_en: &str) -> Result<ShopTexts, Error> {
    let local = |pl: &str, en: &str| -> Result<LocalText, sqlx::Error> {
        Ok(LocalText {
            pl: row.try_get(pl)?,
            en: row.try_get(en)?,
        })
    };
    let get = || -> Result<_, sqlx::Error> {
        let texts = ShopTexts {
            names: local(name_pl, name_en)?,
            tagline: local("tagline_pl", "tagline_en")?,
            description: local("shop_description_pl", "shop_description_en")?,
            care: local("care_pl", "care_en")?,
            badge: local("badge_pl", "badge_en")?,
            tags: Vec::new(),
            specs: Vec::new(),
        };
        let tags: Option<String> = row.try_get("tags")?;
        let specs: Option<String> = row.try_get("specs")?;
        Ok((texts, tags, specs))
    };
    let (mut texts, tags, specs) = get().map_err(internal)?;
    if let Some(json) = tags {
        texts.tags = serde_json::from_str(&json).map_err(internal)?;
    }
    if let Some(json) = specs {
        texts.specs = serde_json::from_str(&json).map_err(internal)?;
    }
    Ok(texts)
}

fn sides(text: &LocalText) -> impl Iterator<Item = &String> {
    [&text.pl, &text.en].into_iter().flatten()
}

fn check_tags(tags: &[LocalText]) -> Result<(), Error> {
    if tags.len() > MAX_TAGS {
        return Err(Error::invalid(format!("at most {MAX_TAGS} tags")));
    }
    for tag in tags {
        if tag.is_empty() {
            return Err(Error::invalid("a tag needs a text"));
        }
        sides(tag).try_for_each(|t| check_line("a tag", t, MAX_TAG_BYTES))?;
    }
    Ok(())
}

fn check_specs(specs: &[Spec]) -> Result<(), Error> {
    if specs.len() > MAX_SPECS {
        return Err(Error::invalid(format!("at most {MAX_SPECS} specs")));
    }
    for spec in specs {
        let languages = |t: &LocalText| (t.pl.is_some(), t.en.is_some());
        if spec.label.is_empty() || languages(&spec.label) != languages(&spec.value) {
            return Err(Error::invalid("a spec needs a label and a value in the same language"));
        }
        sides(&spec.label).try_for_each(|t| check_line("a spec label", t, MAX_SPEC_LABEL_BYTES))?;
        sides(&spec.value).try_for_each(|t| check_line("a spec value", t, MAX_SPEC_VALUE_BYTES))?;
    }
    Ok(())
}

impl ShopTexts {
    /// Every text that breaks a rule, by its column.
    pub(crate) fn problems(&self) -> BTreeMap<&'static str, String> {
        type Check = fn(&str, &str, usize) -> Result<(), Error>;
        let line: Check = check_line;
        let long: Check = check_text;
        let texts = [
            ("name_pl", "name_en", &self.names, MAX_LOCAL_TITLE_BYTES, line),
            ("tagline_pl", "tagline_en", &self.tagline, MAX_TAGLINE_BYTES, line),
            (
                "description_pl",
                "description_en",
                &self.description,
                MAX_LONG_TEXT_BYTES,
                long,
            ),
            ("care_pl", "care_en", &self.care, MAX_LONG_TEXT_BYTES, long),
            ("badge_pl", "badge_en", &self.badge, MAX_BADGE_BYTES, line),
        ];
        let mut found = BTreeMap::new();
        let mut note = |column, checked: Result<(), Error>| {
            if let Err(e) = checked {
                found.insert(column, e.msg);
            }
        };
        for (pl, en, text, cap, check) in texts {
            for (column, side) in [(pl, &text.pl), (en, &text.en)] {
                if let Some(t) = side {
                    note(column, check("the text", t, cap));
                }
            }
        }
        note("tags", check_tags(&self.tags));
        note("specs", check_specs(&self.specs));
        found
    }

    fn json(&self) -> String {
        serde_json::json!({
            "name_pl": self.names.pl,
            "name_en": self.names.en,
            "tagline_pl": self.tagline.pl,
            "tagline_en": self.tagline.en,
            "description_pl": self.description.pl,
            "description_en": self.description.en,
            "care_pl": self.care.pl,
            "care_en": self.care.en,
            "badge_pl": self.badge.pl,
            "badge_en": self.badge.en,
            "tags": (!self.tags.is_empty()).then_some(&self.tags),
            "specs": (!self.specs.is_empty()).then_some(&self.specs),
        })
        .to_string()
    }
}

impl Service {
    /// Replaces the shop texts of a family, or of a product standing alone, if they are still at
    /// revision `expected` (0 when none were ever saved); an absent text leaves the feed's to show.
    pub(crate) async fn save_shop_texts(
        &self,
        id: &str,
        expected: u64,
        texts: &ShopTexts,
        operator: &str,
    ) -> Result<Saved, Error> {
        if let Some((column, problem)) = texts.problems().into_iter().next() {
            return Err(Error::invalid(format!("{column}: {problem}")));
        }
        let expected = i64::try_from(expected).map_err(|_| Error::invalid("the revision is out of range"))?;
        let (outcome, revision): (String, i64) = sqlx::query_as(SAVE_SQL)
            .bind(id)
            .bind(expected)
            .bind(texts.json())
            .bind(operator)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "saved" => Ok(Saved::Saved),
            "stale" => Ok(Saved::Stale(revision.max(0) as u64)),
            "member" => Err(Error::conflict(
                "the product has joined a family; edit the family's texts",
            )),
            _ => Err(Error::not_found("no such family")),
        }
    }
}
