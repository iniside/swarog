use opsapi::Error;
use shippingapi::{ShipmentStatus, MAX_IDEMPOTENCY_KEY_BYTES, MAX_SOURCE_BYTES, MAX_TRACKING_BYTES, SHIPMENT_SOURCES};
use sqlx::PgConnection;

use crate::order_mail::MailKind;
use crate::parcels::{lock_owner, make_parcel};
use crate::service::{emit_status, internal, parse_status, status_text, Service};

pub(crate) fn check_record(tracking: &str, source: &str, idempotency_key: &str) -> Result<(), Error> {
    if tracking.len() > MAX_TRACKING_BYTES {
        return Err(Error::invalid(format!(
            "tracking must be at most {MAX_TRACKING_BYTES} bytes"
        )));
    }
    if source.len() > MAX_SOURCE_BYTES || !SHIPMENT_SOURCES.contains(&source) {
        return Err(Error::invalid(format!("source must be one of {SHIPMENT_SOURCES:?}")));
    }
    if idempotency_key.is_empty() || idempotency_key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        return Err(Error::invalid(format!(
            "idempotency_key must be 1..={MAX_IDEMPOTENCY_KEY_BYTES} bytes"
        )));
    }
    Ok(())
}

pub(crate) fn moves_forward(from: ShipmentStatus, to: ShipmentStatus) -> bool {
    matches!(
        (from, to),
        (ShipmentStatus::Awaiting, ShipmentStatus::Shipped)
            | (ShipmentStatus::Awaiting, ShipmentStatus::Cancelled)
            | (ShipmentStatus::Shipped, ShipmentStatus::Delivered)
    )
}

impl Service {
    pub(crate) async fn record_status(
        &self,
        order_id: String,
        status: ShipmentStatus,
        tracking: String,
        source: String,
        idempotency_key: String,
    ) -> Result<(), Error> {
        check_record(&tracking, &source, &idempotency_key)?;
        let mut tx = self.pool.begin().await.map_err(internal)?;
        if self.carrier.name().is_some() {
            lock_owner(&mut tx, &order_id).await.map_err(internal)?;
        }
        self.record_status_in(&mut tx, &order_id, status, &tracking, &source, &idempotency_key)
            .await?;
        tx.commit().await.map_err(internal)
    }

    /// The part of `record_status` inside the caller's transaction, with arguments that `check_record` admits. While a
    /// carrier is set the caller holds the lock of the order's user. After an `Err` the caller rolls back.
    pub(crate) async fn record_status_in(
        &self,
        conn: &mut PgConnection,
        order_id: &str,
        status: ShipmentStatus,
        tracking: &str,
        source: &str,
        idempotency_key: &str,
    ) -> Result<(), Error> {
        let row: Option<(String, String, String)> =
            sqlx::query_as("SELECT user_id, status, tracking FROM shipping.shipments WHERE order_id = $1 FOR UPDATE")
                .bind(order_id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(internal)?;
        let Some((user_id, current, stored_tracking)) = row else {
            return Err(Error::not_found("no shipment for this order"));
        };
        let known: Option<(String, String)> = sqlx::query_as(
            "SELECT status, tracking FROM shipping.status_records WHERE order_id = $1 AND idempotency_key = $2",
        )
        .bind(order_id)
        .bind(idempotency_key)
        .fetch_optional(&mut *conn)
        .await
        .map_err(internal)?;
        if let Some((known_status, known_tracking)) = known {
            return if known_status == status_text(status) && known_tracking == tracking {
                Ok(())
            } else {
                Err(Error::conflict("the idempotency key was used with other arguments"))
            };
        }
        let current = parse_status(&current)?;
        let next_tracking = if tracking.is_empty() {
            stored_tracking.clone()
        } else {
            tracking.to_owned()
        };
        let moved = if current == status {
            if next_tracking == stored_tracking {
                return Err(Error::conflict(format!(
                    "the shipment is already {} with this tracking",
                    status_text(status)
                )));
            }
            false
        } else if moves_forward(current, status) {
            true
        } else {
            return Err(Error::conflict(format!(
                "a {} shipment does not move to {}",
                status_text(current),
                status_text(status)
            )));
        };
        sqlx::query("UPDATE shipping.shipments SET status = $2, tracking = $3, updated_at = now() WHERE order_id = $1")
            .bind(order_id)
            .bind(status_text(status))
            .bind(&next_tracking)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        sqlx::query(
            "INSERT INTO shipping.status_records (order_id, idempotency_key, status, tracking, source) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(order_id)
        .bind(idempotency_key)
        .bind(status_text(status))
        .bind(tracking)
        .bind(source)
        .execute(&mut *conn)
        .await
        .map_err(internal)?;
        if let Some(carrier) = self.carrier.name() {
            if status == ShipmentStatus::Shipped || next_tracking != stored_tracking {
                make_parcel(&mut *conn, order_id, carrier).await.map_err(internal)?;
            }
        }
        if moved {
            emit_status(&self.bus, &mut *conn, order_id, &user_id, status, &next_tracking)
                .await
                .map_err(internal)?;
            let mail = match status {
                ShipmentStatus::Shipped => Some(MailKind::Shipped),
                ShipmentStatus::Delivered => Some(MailKind::Delivered),
                ShipmentStatus::Awaiting | ShipmentStatus::Cancelled => None,
            };
            if let Some(kind) = mail {
                self.queue_order_mail(&mut *conn, order_id, Some(&user_id), kind)
                    .await
                    .map_err(internal)?;
            }
        }
        if moved && status == ShipmentStatus::Delivered {
            sqlx::query("INSERT INTO shipping.fulfil_jobs (order_id) VALUES ($1) ON CONFLICT (order_id) DO NOTHING")
                .bind(order_id)
                .execute(&mut *conn)
                .await
                .map_err(internal)?;
        }
        Ok(())
    }
}
