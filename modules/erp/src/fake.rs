use std::collections::BTreeMap;

use async_trait::async_trait;
use sqlx::PgPool;
use storeapi::{LocalText, PriceListDecl, PriceRowDecl};

use shippingapi::{Address, OrderAddress, Present};

use crate::adapter::{
    DonePicking, ErpAdapter, ErpError, ErpMedia, ErpProduct, NewSalesOrder, SalesOrder, SalesOrderState,
    ANONYMIZED_NAME,
};
use crate::demo_media::DemoMedia;

pub(crate) struct FakeErp {
    pool: PgPool,
}

fn unavailable<E: std::fmt::Display>(e: E) -> ErpError {
    ErpError::Unavailable(format!("fake erp: {e}"))
}

fn json<T: serde::Serialize>(v: &T) -> Result<String, ErpError> {
    serde_json::to_string(v).map_err(|e| ErpError::Rejected(format!("fake erp: {e}")))
}

impl FakeErp {
    pub(crate) fn new(pool: PgPool) -> FakeErp {
        FakeErp { pool }
    }

    pub(crate) async fn complete_picking(&self, reference: &str, tracking: &str) -> Result<bool, ErpError> {
        let done = sqlx::query(
            "UPDATE erp.fake_sales_orders SET picking_done = true, tracking = $2 WHERE reference = $1 AND state = 'sale'",
        )
        .bind(reference)
        .bind(tracking)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?
        .rows_affected();
        Ok(done > 0)
    }

    pub(crate) async fn put_product(&self, p: &ErpProduct) -> Result<(), ErpError> {
        // A rewritten title or description drops its Polish and English texts, which would otherwise
        // be shown beside the new words.
        sqlx::query(
            "WITH stale AS ( \
               UPDATE erp.fake_product_details d \
                  SET details = d.details \
                      #- CASE WHEN p.title <> $2 THEN '{texts,title}'::text[] ELSE '{}'::text[] END \
                      #- CASE WHEN p.description <> $3 THEN '{texts,description}'::text[] ELSE '{}'::text[] END \
                 FROM erp.fake_products p WHERE p.external_ref = $1 AND d.external_ref = $1 \
             ) \
             INSERT INTO erp.fake_products (external_ref, title, description, price, currency, active, level) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (external_ref) DO UPDATE SET title = EXCLUDED.title, description = EXCLUDED.description, \
                    price = EXCLUDED.price, currency = EXCLUDED.currency, active = EXCLUDED.active, level = EXCLUDED.level",
        )
        .bind(&p.external_ref)
        .bind(&p.title)
        .bind(&p.description)
        .bind(p.price)
        .bind(&p.currency)
        .bind(p.active)
        .bind(p.level)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(())
    }

    /// Adds the products whose reference the fake ERP does not hold, with their details, and
    /// answers how many; a product already there is left as it is.
    pub(crate) async fn load(&self, products: &[ErpProduct]) -> Result<u64, ErpError> {
        let rows: Vec<serde_json::Value> = products
            .iter()
            .map(|p| {
                serde_json::json!({
                    "external_ref": p.external_ref, "title": p.title, "description": p.description,
                    "price": p.price, "currency": p.currency, "active": p.active, "level": p.level,
                    "details": p.details,
                })
            })
            .collect();
        let added = sqlx::query(
            "WITH input AS ( \
               SELECT * FROM jsonb_to_recordset($1::jsonb) AS x(external_ref text, title text, description text, \
                      price bigint, currency text, active boolean, level bigint, details jsonb) \
             ), added AS ( \
               INSERT INTO erp.fake_products (external_ref, title, description, price, currency, active, level) \
               SELECT external_ref, title, description, price, currency, active, level FROM input \
               ON CONFLICT (external_ref) DO NOTHING RETURNING external_ref \
             ) \
             INSERT INTO erp.fake_product_details (external_ref, details) \
             SELECT i.external_ref, i.details FROM added a JOIN input i USING (external_ref) \
             ON CONFLICT (external_ref) DO UPDATE SET details = EXCLUDED.details",
        )
        .bind(json(&rows)?)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?
        .rows_affected();
        Ok(added)
    }

    /// Gives each product of `media` the fake ERP holds, and keeps no media for, its files, and
    /// answers how many products that was.
    pub(crate) async fn load_media(&self, media: &[DemoMedia]) -> Result<u64, ErpError> {
        let mut given = 0;
        for product in media {
            let keys: Vec<String> = product
                .files
                .iter()
                .map(|f| crate::media::sha256_hex(f.bytes))
                .collect();
            let data: Vec<Vec<u8>> = product.files.iter().map(|f| f.bytes.to_vec()).collect();
            let pl: Vec<Option<&str>> = product.files.iter().map(|f| f.alt.pl.as_deref()).collect();
            let en: Vec<Option<&str>> = product.files.iter().map(|f| f.alt.en.as_deref()).collect();
            let rows = sqlx::query(
                "WITH target AS ( \
                   SELECT external_ref FROM erp.fake_products p WHERE p.external_ref = $1 \
                      AND NOT EXISTS (SELECT 1 FROM erp.fake_product_media m WHERE m.external_ref = $1) \
                 ), files AS ( \
                   INSERT INTO erp.fake_media_files (key, data) \
                   SELECT f.key, f.data FROM target, unnest($2::text[], $3::bytea[]) AS f(key, data) \
                   ON CONFLICT (key) DO NOTHING \
                 ) \
                 INSERT INTO erp.fake_product_media (external_ref, position, key, alt_pl, alt_en) \
                 SELECT target.external_ref, f.place - 1, f.key, f.pl, f.en \
                   FROM target, unnest($2::text[], $4::text[], $5::text[]) WITH ORDINALITY AS f(key, pl, en, place) \
                 ON CONFLICT (external_ref, position) DO NOTHING",
            )
            .bind(&product.external_ref)
            .bind(&keys)
            .bind(&data)
            .bind(&pl)
            .bind(&en)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?
            .rows_affected();
            given += u64::from(rows > 0);
        }
        Ok(given)
    }

    /// Adds the lists whose reference the fake ERP does not hold and answers how many; a list already there is
    /// left as it is.
    pub(crate) async fn add_price_lists(&self, lists: &[PriceListDecl]) -> Result<u64, ErpError> {
        let added = sqlx::query(
            "INSERT INTO erp.fake_price_lists (reference, name, currency, rows) \
             SELECT reference, name, currency, rows \
               FROM jsonb_to_recordset($1::jsonb) AS x(reference text, name text, currency text, rows jsonb) \
             ON CONFLICT (reference) DO NOTHING",
        )
        .bind(json(&lists)?)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?
        .rows_affected();
        Ok(added)
    }

    /// Whether the fake ERP holds the list, which it then has as given.
    pub(crate) async fn save_price_list(&self, list: &PriceListDecl) -> Result<bool, ErpError> {
        let saved = sqlx::query(
            "UPDATE erp.fake_price_lists SET name = $2, currency = $3, rows = $4::jsonb WHERE reference = $1",
        )
        .bind(&list.reference)
        .bind(&list.name)
        .bind(&list.currency)
        .bind(json(&list.rows)?)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?
        .rows_affected();
        Ok(saved > 0)
    }

    pub(crate) async fn remove_price_list(&self, reference: &str) -> Result<bool, ErpError> {
        let removed = sqlx::query("DELETE FROM erp.fake_price_lists WHERE reference = $1")
            .bind(reference)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?
            .rows_affected();
        Ok(removed > 0)
    }

    /// The list of this reference, or every one without a reference.
    pub(crate) async fn held_price_lists(&self, reference: Option<&str>) -> Result<Vec<PriceListDecl>, ErpError> {
        let lists: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT reference, name, currency, rows::text FROM erp.fake_price_lists \
              WHERE $1::text IS NULL OR reference = $1 ORDER BY reference",
        )
        .bind(reference)
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        lists
            .into_iter()
            .map(|(reference, name, currency, rows)| {
                let rows: Vec<PriceRowDecl> = serde_json::from_str(&rows).map_err(unavailable)?;
                Ok(PriceListDecl {
                    reference,
                    name,
                    currency,
                    rows,
                })
            })
            .collect()
    }

    pub(crate) async fn remove_product(&self, external_ref: &str) -> Result<(), ErpError> {
        sqlx::query(
            "WITH forgotten AS (DELETE FROM erp.fake_product_details WHERE external_ref = $1), \
             unshown AS (DELETE FROM erp.fake_product_media WHERE external_ref = $1) \
             DELETE FROM erp.fake_products WHERE external_ref = $1",
        )
        .bind(external_ref)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(())
    }

    pub(crate) async fn set_level(&self, external_ref: &str, level: i64) -> Result<bool, ErpError> {
        let done = sqlx::query("UPDATE erp.fake_products SET level = $2 WHERE external_ref = $1")
            .bind(external_ref)
            .bind(level)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?
            .rows_affected();
        Ok(done > 0)
    }

    async fn move_level(conn: &mut sqlx::PgConnection, lines: &str, sign: i64) -> Result<(), ErpError> {
        sqlx::query(
            "UPDATE erp.fake_products p SET level = p.level + $2 * l.quantity \
               FROM (SELECT external_ref, sum(quantity)::bigint AS quantity \
                       FROM jsonb_to_recordset($1::jsonb) AS x(external_ref text, quantity bigint) \
                      GROUP BY external_ref) l \
              WHERE p.external_ref = l.external_ref",
        )
        .bind(lines)
        .bind(sign)
        .execute(conn)
        .await
        .map_err(unavailable)?;
        Ok(())
    }

    async fn sales_order_for_update(
        conn: &mut sqlx::PgConnection,
        id: &str,
    ) -> Result<Option<(String, bool, String)>, ErpError> {
        sqlx::query_as("SELECT state, picking_done, lines::text FROM erp.fake_sales_orders WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(conn)
            .await
            .map_err(unavailable)
    }
}

#[async_trait]
impl ErpAdapter for FakeErp {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        let row: Option<(String, String, bool, String)> = sqlx::query_as(
            "SELECT id, state, picking_done, currency FROM erp.fake_sales_orders WHERE reference = $1 \
              ORDER BY created_at, id LIMIT 1",
        )
        .bind(reference)
        .fetch_optional(&self.pool)
        .await
        .map_err(unavailable)?;
        row.map(|(id, state, shipped, currency)| {
            let state = match state.as_str() {
                "draft" => SalesOrderState::Draft,
                "sale" => SalesOrderState::Confirmed,
                "cancel" => SalesOrderState::Cancelled,
                other => return Err(unavailable(format!("unknown state {other:?}"))),
            };
            Ok(SalesOrder {
                id,
                state,
                shipped,
                currency: Some(currency),
            })
        })
        .transpose()
    }

    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        let customer = OrderAddress {
            address: order.address.clone(),
            email: order.email.clone(),
            present: None,
        };
        sqlx::query_scalar(
            "WITH made AS ( \
               INSERT INTO erp.fake_sales_orders (reference, customer, address, currency, lines) \
               VALUES ($1, $2, $3::jsonb, $4, $5::jsonb) RETURNING id \
             ), company AS ( \
               INSERT INTO erp.fake_sales_order_companies (sales_order_id, company_id, name, tax_number, address) \
               SELECT made.id, c.id, c.name, c.tax_number, c.address \
                 FROM made, jsonb_to_record($6::jsonb) AS c(id text, name text, tax_number text, address jsonb) \
                WHERE $6::text IS NOT NULL \
             ) \
             SELECT id FROM made",
        )
        .bind(&order.reference)
        .bind(&order.customer)
        .bind(json(&customer)?)
        .bind(&order.currency)
        .bind(json(&order.lines)?)
        .bind(order.company.as_ref().map(json).transpose()?)
        .fetch_one(&self.pool)
        .await
        .map_err(unavailable)
    }

    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError> {
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        match FakeErp::sales_order_for_update(&mut tx, id).await? {
            Some((state, _, lines)) if state == "draft" => {
                sqlx::query("UPDATE erp.fake_sales_orders SET state = 'sale' WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(unavailable)?;
                FakeErp::move_level(&mut tx, &lines, -1).await?;
            }
            Some((state, _, _)) if state == "sale" => {}
            _ => {
                return Err(ErpError::Rejected(format!(
                    "fake erp: sales order {id} is cancelled or unknown"
                )))
            }
        }
        tx.commit().await.map_err(unavailable)
    }

    async fn note_present(&self, id: &str, present: &Present) -> Result<(), ErpError> {
        sqlx::query(
            "UPDATE erp.fake_sales_orders SET address = address || jsonb_build_object('present', $2::jsonb) WHERE id = $1",
        )
        .bind(id)
        .bind(json(present)?)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(())
    }

    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        match FakeErp::sales_order_for_update(&mut tx, id).await? {
            Some((state, false, lines)) => {
                sqlx::query("UPDATE erp.fake_sales_orders SET state = 'cancel' WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(unavailable)?;
                if state == "sale" {
                    FakeErp::move_level(&mut tx, &lines, 1).await?;
                }
            }
            _ => {
                return Err(ErpError::Rejected(format!(
                    "fake erp: sales order {id} is shipped or unknown"
                )))
            }
        }
        tx.commit().await.map_err(unavailable)
    }

    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        type Row = (String, String, String, i64, String, bool, i64, Option<String>);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT p.external_ref, p.title, p.description, p.price, p.currency, p.active, p.level, d.details::text \
               FROM erp.fake_products p LEFT JOIN erp.fake_product_details d USING (external_ref) \
              ORDER BY p.external_ref",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        rows.into_iter()
            .map(
                |(external_ref, title, description, price, currency, active, level, details)| {
                    let details = details
                        .map(|d| serde_json::from_str(&d))
                        .transpose()
                        .map_err(unavailable)?
                        .unwrap_or_default();
                    Ok(ErpProduct {
                        id: external_ref.clone(),
                        external_ref,
                        title,
                        description,
                        price: Some(price),
                        currency,
                        active,
                        level,
                        details,
                    })
                },
            )
            .collect()
    }

    async fn product_media(&self) -> Result<BTreeMap<String, Vec<ErpMedia>>, ErpError> {
        type Row = (String, Option<String>, Option<String>, Option<String>);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT p.external_ref, m.key, m.alt_pl, m.alt_en FROM erp.fake_products p \
               LEFT JOIN erp.fake_product_media m USING (external_ref) ORDER BY p.external_ref, m.position",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        let mut lists: BTreeMap<String, Vec<ErpMedia>> = BTreeMap::new();
        for (external_ref, key, pl, en) in rows {
            let list = lists.entry(external_ref).or_default();
            if let Some(key) = key {
                list.push(ErpMedia {
                    key,
                    alt: LocalText { pl, en },
                    unusable: None,
                });
            }
        }
        Ok(lists)
    }

    async fn media_file(&self, key: &str) -> Result<Vec<u8>, ErpError> {
        sqlx::query_scalar("SELECT data FROM erp.fake_media_files WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(unavailable)?
            .ok_or_else(|| ErpError::Rejected(format!("fake erp: no media file {key}")))
    }

    async fn price_lists(&self) -> Result<Option<Vec<PriceListDecl>>, ErpError> {
        self.held_price_lists(None).await.map(Some)
    }

    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT id, reference, tracking FROM erp.fake_sales_orders \
              WHERE picking_done AND state = 'sale' ORDER BY created_at, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(rows
            .into_iter()
            .map(|(picking_id, reference, tracking)| DonePicking {
                picking_id,
                reference,
                tracking,
            })
            .collect())
    }

    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        let address = Address {
            recipient: ANONYMIZED_NAME.to_owned(),
            line1: String::new(),
            line2: String::new(),
            postal_code: String::new(),
            city: String::new(),
            country: String::new(),
            phone: String::new(),
        };
        sqlx::query("UPDATE erp.fake_sales_orders SET address = $2::jsonb WHERE customer = $1")
            .bind(customer)
            .bind(json(&address)?)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(())
    }

    async fn clear_order_texts(&self, references: &[String], text_refs: &[String]) -> Result<(), ErpError> {
        sqlx::query(
            "UPDATE erp.fake_sales_orders SET address = address - 'present', lines = ( \
               SELECT COALESCE(jsonb_agg(CASE WHEN l.line->>'external_ref' = ANY($2) THEN l.line - 'description' \
                                              ELSE l.line END ORDER BY l.place), '[]'::jsonb) \
                 FROM jsonb_array_elements(lines) WITH ORDINALITY AS l(line, place)) \
              WHERE reference = ANY($1)",
        )
        .bind(references)
        .bind(text_refs)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(())
    }
}
