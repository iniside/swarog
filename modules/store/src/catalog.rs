use std::collections::HashSet;

use opsapi::Error;
use storeapi::{
    Offer, PriceReduction, PriceSource, Product, ProductDecl, ProductKind, ProductPage, ProductView, StockView,
    CURRENCY_CODE_BYTES, DEFAULT_PAGE_LIMIT, MAX_CURSOR_BYTES, MAX_DESCRIPTION_BYTES, MAX_EXTERNAL_REF_BYTES,
    MAX_FEED_BATCH, MAX_PAGE_LIMIT, MAX_PRICE, MAX_SOURCE_BYTES, MAX_TITLE_BYTES, SOURCE_OWN, SOURCE_VIRTUAL,
};

use crate::delivery::is_goods;
use crate::families;
use crate::prices::current_claim_join;
use crate::rfc3339::is_rfc3339;
use crate::service::{db_code, internal, Service};

/// The columns of [`ProductRow`], over `store.products p`, `store.offers o` and
/// [`current_claim_join`].
macro_rules! product_columns {
    ($description:literal) => {
        concat!(
            "p.id AS product_id, p.source, p.external_ref, p.kind, p.title, ",
            $description,
            " AS description, o.price, o.price_source, o.currency, \
              to_char(o.available_from AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS available_from, \
              to_char(o.available_until AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS available_until, \
              o.active AND p.retired_at IS NULL AS active, GREATEST(store.available(p.id), 0) AS available, \
              pc.lowest_price, \
              to_char(pc.starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS reduced_at "
        )
    };
}

/// Whether `store.products p` with `store.offers o` is offered now, goods or not.
macro_rules! is_offered {
    () => {
        "(p.retired_at IS NULL AND o.active \
          AND (o.available_from IS NULL OR o.available_from <= now()) \
          AND (o.available_until IS NULL OR o.available_until > now()))"
    };
}

/// Whether a customer can buy `store.products p` with `store.offers o` now.
macro_rules! on_sale {
    () => {
        concat!(
            "(",
            $crate::catalog::is_offered!(),
            " AND ",
            $crate::delivery::is_goods!(),
            ")"
        )
    };
}

pub(crate) use {is_offered, on_sale, product_columns};

macro_rules! product_select {
    () => {
        concat!(
            "SELECT ",
            product_columns!("p.description"),
            "FROM store.products p JOIN store.offers o ON o.product_id = p.id ",
            current_claim_join!()
        )
    };
}

const LIST_SQL: &str = concat!(
    product_select!(),
    "WHERE ",
    on_sale!(),
    " AND ($1::text IS NULL OR p.id > $1) \
     ORDER BY p.id LIMIT $2"
);

const GET_SQL: &str = concat!(product_select!(), "WHERE p.id = $1 AND ", is_goods!());

// Every writer of several product rows locks them in id order, as store.reserve does.
pub(crate) const LOCK_EXISTING_SQL: &str =
    "SELECT 1 FROM store.products WHERE source = $1 AND external_ref = ANY ($2) \
     ORDER BY id FOR NO KEY UPDATE";

const UPSERT_SQL: &str = "\
WITH input AS ( \
  SELECT * FROM unnest($2::text[], $3::text[], $4::text[], $5::text[], $6::bigint[], $7::text[], \
                       $8::text[], $9::text[], $10::text[], $11::bool[]) \
    AS t(external_ref, kind, title, description, price, price_source, currency, \
         available_from, available_until, active) \
), p AS ( \
  INSERT INTO store.products AS cur (source, external_ref, kind, title, description) \
  SELECT $1, external_ref, kind, title, description FROM input \
  ON CONFLICT (source, external_ref) DO UPDATE \
     SET kind = EXCLUDED.kind, title = EXCLUDED.title, description = EXCLUDED.description, \
         retired_at = NULL, updated_at = now() \
  RETURNING cur.id, cur.external_ref \
) \
INSERT INTO store.offers AS cur \
       (product_id, price, price_source, currency, available_from, available_until, active) \
SELECT p.id, i.price, i.price_source, i.currency, i.available_from::timestamptz, \
       i.available_until::timestamptz, i.active \
  FROM p JOIN input i ON i.external_ref = p.external_ref \
ON CONFLICT (product_id) DO UPDATE \
   SET price = EXCLUDED.price, price_source = EXCLUDED.price_source, currency = EXCLUDED.currency, \
       available_from = EXCLUDED.available_from, available_until = EXCLUDED.available_until, \
       active = EXCLUDED.active, updated_at = now()";

pub(crate) type ProductRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    bool,
    i64,
    Option<i64>,
    Option<String>,
);

fn kind_str(kind: ProductKind) -> &'static str {
    match kind {
        ProductKind::Physical => "physical",
    }
}

fn price_source_str(source: PriceSource) -> &'static str {
    match source {
        PriceSource::Fiat => "fiat",
    }
}

pub(crate) fn view(row: ProductRow) -> Result<ProductView, Error> {
    let (
        id,
        source,
        external_ref,
        kind,
        title,
        description,
        price,
        price_source,
        currency,
        from,
        until,
        active,
        available,
        lowest_price,
        reduced_at,
    ) = row;
    let kind = match kind.as_str() {
        "physical" => ProductKind::Physical,
        other => return Err(internal(format!("unknown product kind {other:?}"))),
    };
    let price_source = match price_source.as_str() {
        "fiat" => PriceSource::Fiat,
        other => return Err(internal(format!("unknown price source {other:?}"))),
    };
    Ok(ProductView {
        product: Product {
            id,
            source,
            external_ref,
            kind,
            title,
            description,
        },
        offer: Offer {
            price,
            price_source,
            currency,
            available_from: from,
            available_until: until,
            active,
        },
        stock: StockView { available },
        reduction: lowest_price
            .zip(reduced_at)
            .map(|(lowest_price, starts_at)| PriceReduction {
                lowest_price,
                starts_at,
            }),
    })
}

/// Postgres `text` cannot hold a NUL byte.
fn check_no_nul(what: &str, value: &str) -> Result<(), Error> {
    if value.contains('\0') {
        return Err(Error::invalid(format!("{what} must not contain a NUL byte")));
    }
    Ok(())
}

fn check_source(source: &str) -> Result<(), Error> {
    if source.is_empty() || source.len() > MAX_SOURCE_BYTES {
        return Err(Error::invalid(format!("source must be 1..={MAX_SOURCE_BYTES} bytes")));
    }
    check_no_nul("source", source)
}

pub(crate) fn check_feed_source(source: &str) -> Result<(), Error> {
    if source == SOURCE_OWN || source == SOURCE_VIRTUAL {
        return Err(Error::invalid(format!("source {source:?} is not a feeder source")));
    }
    check_source(source)
}

pub(crate) fn check_external_ref(external_ref: &str) -> Result<(), Error> {
    if external_ref.is_empty() || external_ref.len() > MAX_EXTERNAL_REF_BYTES {
        return Err(Error::invalid(format!(
            "external_ref must be 1..={MAX_EXTERNAL_REF_BYTES} bytes"
        )));
    }
    check_no_nul("external_ref", external_ref)
}

pub(crate) fn check_price(price: i64) -> Result<(), Error> {
    if !(0..=MAX_PRICE).contains(&price) {
        return Err(Error::invalid(format!("price must be 0..={MAX_PRICE}")));
    }
    Ok(())
}

pub(crate) fn check_currency(currency: &str) -> Result<(), Error> {
    if currency.len() != CURRENCY_CODE_BYTES || !currency.bytes().all(|c| c.is_ascii_uppercase()) {
        return Err(Error::invalid("currency must be an ISO 4217 code such as PLN"));
    }
    Ok(())
}

pub(crate) fn check_decls(decls: &[ProductDecl]) -> Result<(), Error> {
    if decls.len() > MAX_FEED_BATCH {
        return Err(Error::invalid(format!("at most {MAX_FEED_BATCH} products per call")));
    }
    let mut seen = HashSet::new();
    for d in decls {
        check_external_ref(&d.external_ref)?;
        if !seen.insert(d.external_ref.as_str()) {
            return Err(Error::invalid(format!(
                "external_ref {:?} appears twice",
                d.external_ref
            )));
        }
        if d.title.is_empty() || d.title.len() > MAX_TITLE_BYTES {
            return Err(Error::invalid(format!("title must be 1..={MAX_TITLE_BYTES} bytes")));
        }
        if d.description.len() > MAX_DESCRIPTION_BYTES {
            return Err(Error::invalid(format!(
                "description must be at most {MAX_DESCRIPTION_BYTES} bytes"
            )));
        }
        check_no_nul("title", &d.title)?;
        check_no_nul("description", &d.description)?;
        let o = &d.offer;
        check_price(o.price)?;
        check_currency(&o.currency)?;
        for bound in [&o.available_from, &o.available_until].into_iter().flatten() {
            if !is_rfc3339(bound) {
                return Err(Error::invalid(format!("{bound:?} is not an RFC 3339 timestamp")));
            }
        }
    }
    families::check_families(decls)
}

pub(crate) fn decode_cursor(cursor: &str) -> Result<Option<&str>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    if cursor.len() > MAX_CURSOR_BYTES || !is_uuid_text(cursor) {
        return Err(Error::invalid("malformed cursor"));
    }
    Ok(Some(cursor))
}

pub(crate) fn resolve_limit(limit: i64) -> Result<i64, Error> {
    match limit {
        l if l < 0 => Err(Error::invalid("limit must not be negative")),
        0 => Ok(DEFAULT_PAGE_LIMIT),
        l => Ok(l.min(MAX_PAGE_LIMIT)),
    }
}

pub(crate) fn is_uuid_text(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

impl Service {
    /// `CatalogFeed::upsert_products`: a feeder's products and offers under `source`.
    pub(crate) async fn upsert_products(&self, source: String, decls: Vec<ProductDecl>) -> Result<(), Error> {
        check_feed_source(&source)?;
        self.upsert(&source, &decls).await
    }

    /// `CatalogFeed::retire`.
    pub(crate) async fn retire(&self, source: String, external_ref: String) -> Result<(), Error> {
        check_feed_source(&source)?;
        self.retire_ref(&source, &external_ref).await
    }

    /// The operator's own products (source `own`), with the feed's upsert semantics.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no caller outside the tests until the operator surface of step 10a"
        )
    )]
    pub async fn upsert_own_products(&self, decls: Vec<ProductDecl>) -> Result<(), Error> {
        self.upsert(SOURCE_OWN, &decls).await
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no caller outside the tests until the operator surface of step 10a"
        )
    )]
    pub async fn retire_own(&self, external_ref: String) -> Result<(), Error> {
        self.retire_ref(SOURCE_OWN, &external_ref).await
    }

    /// `Storefront::list_products`.
    pub(crate) async fn list_products(&self, cursor: String, limit: i64) -> Result<ProductPage, Error> {
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let rows: Vec<ProductRow> = sqlx::query_as(LIST_SQL)
            .bind(after)
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let more = rows.len() as i64 > limit;
        let items = rows
            .into_iter()
            .take(limit as usize)
            .map(view)
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = match (more, items.last()) {
            (true, Some(last)) => last.product.id.clone(),
            _ => String::new(),
        };
        Ok(ProductPage { items, next_cursor })
    }

    /// `Storefront::get_product`: any product by id, retired ones included, so an order's
    /// lines stay readable; the offer reads inactive once the product is retired. One that is not
    /// goods is unknown.
    pub(crate) async fn get_product(&self, product_id: String) -> Result<ProductView, Error> {
        if !is_uuid_text(&product_id) {
            return Err(Error::not_found("no such product"));
        }
        let row: Option<ProductRow> = sqlx::query_as(GET_SQL)
            .bind(&product_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        row.map(view)
            .transpose()?
            .ok_or_else(|| Error::not_found("no such product"))
    }

    async fn upsert(&self, source: &str, decls: &[ProductDecl]) -> Result<(), Error> {
        check_decls(decls)?;
        if decls.is_empty() {
            return Ok(());
        }
        let col = |f: fn(&ProductDecl) -> String| decls.iter().map(f).collect::<Vec<_>>();
        let mut tx = self.pool.begin().await.map_err(internal)?;
        sqlx::query(LOCK_EXISTING_SQL)
            .bind(source)
            .bind(col(|d| d.external_ref.clone()))
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        sqlx::query(UPSERT_SQL)
            .bind(source)
            .bind(col(|d| d.external_ref.clone()))
            .bind(col(|d| kind_str(d.kind).to_owned()))
            .bind(col(|d| d.title.clone()))
            .bind(col(|d| d.description.clone()))
            .bind(decls.iter().map(|d| d.offer.price).collect::<Vec<_>>())
            .bind(col(|d| price_source_str(d.offer.price_source).to_owned()))
            .bind(col(|d| d.offer.currency.clone()))
            .bind(decls.iter().map(|d| d.offer.available_from.clone()).collect::<Vec<_>>())
            .bind(
                decls
                    .iter()
                    .map(|d| d.offer.available_until.clone())
                    .collect::<Vec<_>>(),
            )
            .bind(decls.iter().map(|d| d.offer.active).collect::<Vec<_>>())
            .execute(&mut *tx)
            .await
            .map_err(|e| match db_code(&e) {
                Some((code, Some(c))) if code == "23514" && c == "offers_window_check" => {
                    Error::invalid("available_from must be before available_until")
                }
                _ => internal(e),
            })?;
        families::declare(&mut tx, source, decls).await?;
        tx.commit().await.map_err(internal)
    }

    async fn retire_ref(&self, source: &str, external_ref: &str) -> Result<(), Error> {
        check_external_ref(external_ref)?;
        sqlx::query("SELECT store.retire_product($1, $2)")
            .bind(source)
            .bind(external_ref)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}
