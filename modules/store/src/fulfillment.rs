use opsapi::Error;
use storeapi::MAX_IDEMPOTENCY_KEY_BYTES;

use crate::service::{internal, Service};

pub const MAX_FULFILLER_BYTES: usize = 64;

impl Service {
    pub(crate) async fn report_fulfilled(
        &self,
        order_id: String,
        fulfiller: String,
        idempotency_key: String,
    ) -> Result<(), Error> {
        if idempotency_key.is_empty() || idempotency_key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
            return Err(Error::invalid(format!(
                "idempotency_key must be 1..={MAX_IDEMPOTENCY_KEY_BYTES} bytes"
            )));
        }
        if fulfiller.is_empty() || fulfiller.len() > MAX_FULFILLER_BYTES {
            return Err(Error::invalid(format!(
                "fulfiller must be 1..={MAX_FULFILLER_BYTES} bytes"
            )));
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let state: Option<String> = sqlx::query_scalar("SELECT state FROM store.orders WHERE id = $1 FOR UPDATE")
            .bind(&order_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        match state.as_deref() {
            None => Err(Error::not_found("no such order")),
            Some("paid") => {
                sqlx::query("UPDATE store.orders SET state = 'fulfilled', updated_at = now() WHERE id = $1")
                    .bind(&order_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                sqlx::query(
                    "INSERT INTO store.fulfillments (order_id, fulfiller, idempotency_key) VALUES ($1, $2, $3)",
                )
                .bind(&order_id)
                .bind(&fulfiller)
                .bind(&idempotency_key)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
                tx.commit().await.map_err(internal)
            }
            Some("fulfilled") => {
                let key: Option<String> =
                    sqlx::query_scalar("SELECT idempotency_key FROM store.fulfillments WHERE order_id = $1")
                        .bind(&order_id)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(internal)?;
                if key.as_deref() == Some(idempotency_key.as_str()) {
                    Ok(())
                } else {
                    Err(Error::conflict("the order was fulfilled under another key"))
                }
            }
            Some(other) => Err(Error::conflict(format!("a {other} order is not fulfilled"))),
        }
    }
}
