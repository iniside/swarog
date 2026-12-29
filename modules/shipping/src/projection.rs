use std::sync::Arc;

use bus::{Delivery, TxHandler};
use futures::future::BoxFuture;
use shippingapi::ShipmentStatus;
use sqlx::PgConnection;

use crate::order_mail::MailKind;
use crate::returns::stop_open_returns;
use crate::service::{emit_status, lock_user, Service};

pub(crate) const ORDER_PAID_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "shipping.order-paid.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const ORDER_REFUNDED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "shipping.order-refunded.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "shipping.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PURGE_SWEEP_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "shipping.purge-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PURGE_SCHEDULE_NAME: &str = schedulerevents::schedule_names::USER_PURGE;

/// The tombstones one fire sweeps; a larger backlog drains over several fires.
pub(crate) const USERS_PER_FIRE: i64 = 64;

#[derive(serde::Deserialize)]
struct FiredName {
    name: String,
}

impl Service {
    pub(crate) async fn on_order_paid(
        &self,
        conn: &mut PgConnection,
        e: &storeevents::OrderPaid,
    ) -> Result<(), bus::Error> {
        sqlx::query(
            "INSERT INTO shipping.order_facts (order_id, paid_at) VALUES ($1, now()) \
             ON CONFLICT (order_id) DO UPDATE SET paid_at = COALESCE(order_facts.paid_at, EXCLUDED.paid_at)",
        )
        .bind(&e.order_id)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
        self.queue_order_mail(conn, &e.order_id, Some(&e.user_id), MailKind::Paid)
            .await
            .map_err(bus::Error::transport)
    }

    pub(crate) async fn on_order_refunded(
        &self,
        conn: &mut PgConnection,
        e: &storeevents::OrderRefunded,
    ) -> Result<(), bus::Error> {
        sqlx::query(
            "INSERT INTO shipping.order_facts (order_id, refunded_at) VALUES ($1, now()) \
             ON CONFLICT (order_id) DO UPDATE SET refunded_at = COALESCE(order_facts.refunded_at, EXCLUDED.refunded_at)",
        )
        .bind(&e.order_id)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
        let cancelled: Option<(String, String)> = sqlx::query_as(
            "UPDATE shipping.shipments SET status = 'cancelled', updated_at = now() \
              WHERE order_id = $1 AND status = 'awaiting' RETURNING user_id, tracking",
        )
        .bind(&e.order_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
        if let Some((user_id, tracking)) = cancelled {
            emit_status(
                &self.bus,
                conn,
                &e.order_id,
                &user_id,
                ShipmentStatus::Cancelled,
                &tracking,
            )
            .await?;
        }
        stop_open_returns(&mut *conn, &e.order_id, e.reason)
            .await
            .map_err(bus::Error::transport)?;
        if e.reason == storeevents::RefundReason::Refund {
            self.queue_order_mail(conn, &e.order_id, None, MailKind::Refunded)
                .await
                .map_err(bus::Error::transport)?;
        }
        Ok(())
    }

    pub(crate) async fn sweep_purged_users(&self, conn: &mut PgConnection) -> Result<(), bus::Error> {
        let due: Vec<String> = sqlx::query_scalar(
            "SELECT user_id FROM shipping.purged_users WHERE swept_at IS NULL \
              ORDER BY user_id LIMIT $1 FOR UPDATE SKIP LOCKED",
        )
        .bind(USERS_PER_FIRE)
        .fetch_all(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
        for user_id in &due {
            sqlx::query(
                "DELETE FROM shipping.addresses a USING shipping.shipments s \
                  WHERE a.order_id = s.order_id AND s.user_id = $1",
            )
            .bind(user_id)
            .execute(&mut *conn)
            .await
            .map_err(bus::Error::transport)?;
            // The events and the way of the pretended carrier go with the parcel.
            sqlx::query(
                "DELETE FROM shipping.parcels p USING shipping.shipments s \
                  WHERE p.order_id = s.order_id AND s.user_id = $1",
            )
            .bind(user_id)
            .execute(&mut *conn)
            .await
            .map_err(bus::Error::transport)?;
            sqlx::query("DELETE FROM shipping.saved_addresses WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *conn)
                .await
                .map_err(bus::Error::transport)?;
            sqlx::query("DELETE FROM shipping.order_mail_jobs WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *conn)
                .await
                .map_err(bus::Error::transport)?;
            sqlx::query("DELETE FROM shipping.short_mail_jobs WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *conn)
                .await
                .map_err(bus::Error::transport)?;
            sqlx::query(
                "DELETE FROM shipping.return_mail_jobs j USING shipping.returns r \
                  WHERE j.return_id = r.id AND r.user_id = $1",
            )
            .bind(user_id)
            .execute(&mut *conn)
            .await
            .map_err(bus::Error::transport)?;
            sqlx::query(
                "DELETE FROM shipping.return_notice_jobs j USING shipping.returns r \
                  WHERE j.return_id = r.id AND r.user_id = $1",
            )
            .bind(user_id)
            .execute(&mut *conn)
            .await
            .map_err(bus::Error::transport)?;
            sqlx::query(
                "DELETE FROM shipping.return_texts t USING shipping.returns r \
                  WHERE t.return_id = r.id AND r.user_id = $1",
            )
            .bind(user_id)
            .execute(&mut *conn)
            .await
            .map_err(bus::Error::transport)?;
            sqlx::query("UPDATE shipping.purged_users SET swept_at = now() WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *conn)
                .await
                .map_err(bus::Error::transport)?;
        }
        Ok(())
    }
}

pub(crate) async fn plant_purged_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    lock_user(&mut *conn, user_id).await.map_err(bus::Error::transport)?;
    sqlx::query("INSERT INTO shipping.purged_users (user_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(user_id)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) struct PurgeSweepHandler {
    pub(crate) svc: Arc<Service>,
}

impl TxHandler for PurgeSweepHandler {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, payload: Vec<u8>) -> BoxFuture<'a, Result<(), bus::Error>> {
        Box::pin(async move {
            let conn = delivery.tx.downcast::<PgConnection>()?;
            let fired: FiredName = serde_json::from_slice(&payload).map_err(bus::Error::from)?;
            if fired.name != PURGE_SCHEDULE_NAME {
                return Ok(());
            }
            self.svc.sweep_purged_users(conn).await
        })
    }
}
