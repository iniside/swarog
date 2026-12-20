use async_trait::async_trait;
use sqlx::PgPool;

use crate::adapter::{ErpAdapter, ErpError, NewSalesOrder, SalesOrder, SalesOrderState};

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
    pub(crate) async fn complete_picking(&self, reference: &str) -> Result<bool, ErpError> {
        let done =
            sqlx::query("UPDATE erp.fake_sales_orders SET picking_done = true WHERE reference = $1 AND state = 'sale'")
                .bind(reference)
                .execute(&self.pool)
                .await
                .map_err(unavailable)?
                .rows_affected();
        Ok(done > 0)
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
        let confirmed =
            sqlx::query("UPDATE erp.fake_sales_orders SET state = 'sale' WHERE id = $1 AND state <> 'cancel'")
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(unavailable)?
                .rows_affected();
        if confirmed == 0 {
            return Err(ErpError::Rejected(format!(
                "fake erp: sales order {id} is cancelled or unknown"
            )));
        }
        Ok(())
    }

    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        let cancelled =
            sqlx::query("UPDATE erp.fake_sales_orders SET state = 'cancel' WHERE id = $1 AND NOT picking_done")
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(unavailable)?
                .rows_affected();
        if cancelled == 0 {
            return Err(ErpError::Rejected(format!(
                "fake erp: sales order {id} is shipped or unknown"
            )));
        }
        Ok(())
    }
}
