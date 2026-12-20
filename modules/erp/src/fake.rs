use async_trait::async_trait;
use sqlx::PgPool;

use shippingapi::Address;

use crate::adapter::{
    DonePicking, ErpAdapter, ErpError, ErpProduct, NewSalesOrder, SalesOrder, SalesOrderState, ANONYMIZED_NAME,
};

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

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no caller outside the tests until the fake ERP controls of step 10b"
        )
    )]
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

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no caller outside the tests until the fake ERP controls of step 10b"
        )
    )]
    pub(crate) async fn put_product(&self, p: &ErpProduct) -> Result<(), ErpError> {
        sqlx::query(
            "INSERT INTO erp.fake_products (external_ref, title, description, price, currency, active, level) \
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

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no caller outside the tests until the fake ERP controls of step 10b"
        )
    )]
    pub(crate) async fn remove_product(&self, external_ref: &str) -> Result<(), ErpError> {
        sqlx::query("DELETE FROM erp.fake_products WHERE external_ref = $1")
            .bind(external_ref)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(())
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
        let row: Option<(String, String, bool)> = sqlx::query_as(
            "SELECT id, state, picking_done FROM erp.fake_sales_orders WHERE reference = $1 \
              ORDER BY created_at, id LIMIT 1",
        )
        .bind(reference)
        .fetch_optional(&self.pool)
        .await
        .map_err(unavailable)?;
        row.map(|(id, state, shipped)| {
            let state = match state.as_str() {
                "draft" => SalesOrderState::Draft,
                "sale" => SalesOrderState::Confirmed,
                "cancel" => SalesOrderState::Cancelled,
                other => return Err(unavailable(format!("unknown state {other:?}"))),
            };
            Ok(SalesOrder { id, state, shipped })
        })
        .transpose()
    }

    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        sqlx::query_scalar(
            "INSERT INTO erp.fake_sales_orders (reference, customer, address, currency, lines) \
             VALUES ($1, $2, $3::jsonb, $4, $5::jsonb) RETURNING id",
        )
        .bind(&order.reference)
        .bind(&order.customer)
        .bind(json(&order.address)?)
        .bind(&order.currency)
        .bind(json(&order.lines)?)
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
        type Row = (String, String, String, i64, String, bool, i64);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT external_ref, title, description, price, currency, active, level \
               FROM erp.fake_products ORDER BY external_ref",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(rows
            .into_iter()
            .map(
                |(external_ref, title, description, price, currency, active, level)| ErpProduct {
                    external_ref,
                    title,
                    description,
                    price,
                    currency,
                    active,
                    level,
                },
            )
            .collect())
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
}
