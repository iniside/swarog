//! A product's media list: which stored files it shows, in what order and with what alt text.

use std::collections::HashSet;

use opsapi::Error;
use sqlx::PgExecutor;
use storeapi::{
    MediaDecl, MediaListOutcome, MAX_MEDIA_ALT_BYTES, MAX_PRODUCT_IMAGES, MAX_PRODUCT_MODELS, MEDIA_SHA256_BYTES,
};

use crate::catalog::{check_external_ref, check_feed_source};
use crate::families::{check_line, each_language};
use crate::media_route::is_address;
use crate::service::{internal, Service};

/// The lock order is the product, then its new files, then its former ones, each set by hash. New
/// files take a key share lock, which conflicts with the sweep alone, and the sweep never waits.
pub(crate) const MEDIA_LIST_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.replace_media(
	p_source text, p_external_ref text, p_files text[], p_alt_pl text[], p_alt_en text[],
	p_max_images bigint, p_max_models bigint, OUT outcome text, OUT missing text[]
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_product text;
	v_images  bigint;
	v_models  bigint;
	v_former  text[];
BEGIN
	SELECT p.id INTO v_product FROM store.products p
	 WHERE p.source = p_source AND p.external_ref = p_external_ref
	   FOR NO KEY UPDATE;
	IF v_product IS NULL THEN
		outcome := 'unknown';
		RETURN;
	END IF;

	PERFORM 1 FROM store.media_files f WHERE f.sha256 = ANY (p_files) ORDER BY f.sha256 FOR KEY SHARE;
	SELECT count(*) FILTER (WHERE f.media_type LIKE 'image/%'),
	       count(*) FILTER (WHERE f.media_type LIKE 'model/%'),
	       array_agg(i.sha256 ORDER BY i.place) FILTER (WHERE f.sha256 IS NULL)
	  INTO v_images, v_models, missing
	  FROM unnest(p_files) WITH ORDINALITY AS i(sha256, place)
	  LEFT JOIN store.media_files f ON f.sha256 = i.sha256;
	IF v_images > p_max_images OR v_models > p_max_models THEN
		outcome := 'too_many';
		RETURN;
	END IF;
	IF missing IS NOT NULL THEN
		outcome := 'missing';
		RETURN;
	END IF;

	SELECT array_agg(m.sha256) INTO v_former FROM store.product_media m
	 WHERE m.product_id = v_product AND m.sha256 <> ALL (p_files);
	PERFORM 1 FROM store.media_files f WHERE f.sha256 = ANY (v_former) ORDER BY f.sha256 FOR NO KEY UPDATE;
	UPDATE store.media_files f SET idle_since = now() WHERE f.sha256 = ANY (v_former);

	DELETE FROM store.product_media m WHERE m.product_id = v_product AND m.position >= cardinality(p_files);
	-- A type that is neither has no kind, and the NOT NULL refuses it.
	INSERT INTO store.product_media AS cur (product_id, position, sha256, kind, alt_pl, alt_en)
	SELECT v_product, i.place - 1, i.sha256,
	       CASE WHEN f.media_type LIKE 'image/%' THEN 'image' WHEN f.media_type LIKE 'model/%' THEN 'model' END,
	       i.alt_pl, i.alt_en
	  FROM unnest(p_files, p_alt_pl, p_alt_en) WITH ORDINALITY AS i(sha256, alt_pl, alt_en, place)
	  JOIN store.media_files f ON f.sha256 = i.sha256
	ON CONFLICT (product_id, position) DO UPDATE
	   SET sha256 = EXCLUDED.sha256, kind = EXCLUDED.kind, alt_pl = EXCLUDED.alt_pl, alt_en = EXCLUDED.alt_en
	 WHERE (cur.sha256, cur.kind, cur.alt_pl, cur.alt_en)
	       IS DISTINCT FROM (EXCLUDED.sha256, EXCLUDED.kind, EXCLUDED.alt_pl, EXCLUDED.alt_en);
	outcome := 'replaced';
END
$fn$;
"#;

const REPLACE_SQL: &str = "SELECT outcome, missing FROM store.replace_media($1, $2, $3, $4, $5, $6, $7)";

fn check_list(media: &[MediaDecl]) -> Result<(), Error> {
    if media.len() > MAX_PRODUCT_IMAGES + MAX_PRODUCT_MODELS {
        return Err(too_many());
    }
    let mut seen = HashSet::new();
    for m in media {
        if !is_address(&m.sha256) {
            return Err(Error::invalid(format!(
                "sha256 must be {MEDIA_SHA256_BYTES} lowercase hex digits"
            )));
        }
        if !seen.insert(m.sha256.as_str()) {
            return Err(Error::invalid(format!("file {} appears twice", m.sha256)));
        }
        each_language(&m.alt, "alt text", MAX_MEDIA_ALT_BYTES, check_line)?;
    }
    Ok(())
}

fn too_many() -> Error {
    Error::invalid(format!(
        "at most {MAX_PRODUCT_IMAGES} pictures and {MAX_PRODUCT_MODELS} 3D model per product"
    ))
}

async fn replace_on(
    db: impl PgExecutor<'_>,
    source: &str,
    external_ref: &str,
    media: &[MediaDecl],
) -> Result<MediaListOutcome, Error> {
    let col = |f: fn(&MediaDecl) -> Option<&str>| media.iter().map(f).collect::<Vec<_>>();
    let (outcome, missing): (String, Option<Vec<String>>) = sqlx::query_as(REPLACE_SQL)
        .bind(source)
        .bind(external_ref)
        .bind(media.iter().map(|m| m.sha256.as_str()).collect::<Vec<_>>())
        .bind(col(|m| m.alt.pl.as_deref()))
        .bind(col(|m| m.alt.en.as_deref()))
        .bind(MAX_PRODUCT_IMAGES as i64)
        .bind(MAX_PRODUCT_MODELS as i64)
        .fetch_one(db)
        .await
        .map_err(internal)?;
    match (outcome.as_str(), missing) {
        ("replaced", None) => Ok(MediaListOutcome::Replaced),
        ("missing", Some(hashes)) => Ok(MediaListOutcome::Missing(hashes)),
        ("unknown", _) => Err(Error::not_found("no such product")),
        ("too_many", _) => Err(too_many()),
        (other, _) => Err(internal(format!("replace_media answered {other:?}"))),
    }
}

impl Service {
    /// `CatalogFeed::replace_media`.
    pub(crate) async fn replace_media(
        &self,
        source: String,
        external_ref: String,
        media: Vec<MediaDecl>,
    ) -> Result<MediaListOutcome, Error> {
        check_feed_source(&source)?;
        check_external_ref(&external_ref)?;
        check_list(&media)?;
        replace_on(&self.pool, &source, &external_ref, &media).await
    }
}

#[cfg(test)]
#[path = "media_lists_tests.rs"]
mod tests;
