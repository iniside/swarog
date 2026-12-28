use std::sync::{Arc, OnceLock};

use bus::Bus;
use opsapi::{Error, Identity};
use shippingapi::ShipmentStatus;
use sqlx::PgPool;
use storeapi::{Fulfillment, OrderProblems, Orders, PartialRefunds};

use crate::carrier::Carrier;
use crate::order_mail::OrderMail;
use crate::points::Points;
use crate::returns::DEFAULT_RETURN_DAYS;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) bus: Arc<Bus>,
    pub(crate) orders: OnceLock<Arc<dyn Orders>>,
    pub(crate) fulfillment: OnceLock<Arc<dyn Fulfillment>>,
    pub(crate) refunds: OnceLock<Arc<dyn PartialRefunds>>,
    pub(crate) problems: OnceLock<Arc<dyn OrderProblems>>,
    /// While it is not set no mail job is queued and none is sent.
    pub(crate) order_mail: OnceLock<OrderMail>,
    /// How many days after the delivery a customer can ask for a return.
    pub(crate) return_days: i32,
    pub(crate) points: Points,
    /// Without a provider no order gets a parcel.
    pub(crate) carrier: Carrier,
}

impl Service {
    pub(crate) fn new(pool: PgPool, bus: Arc<Bus>) -> Service {
        Service {
            pool,
            bus,
            orders: OnceLock::new(),
            fulfillment: OnceLock::new(),
            refunds: OnceLock::new(),
            problems: OnceLock::new(),
            order_mail: OnceLock::new(),
            return_days: DEFAULT_RETURN_DAYS,
            points: Points::new(None),
            carrier: Carrier::new(None),
        }
    }

    pub(crate) fn orders(&self) -> Result<&Arc<dyn Orders>, Error> {
        self.orders
            .get()
            .ok_or_else(|| Error::internal("shipping: store orders are not wired"))
    }

    pub(crate) fn fulfillment(&self) -> Result<&Arc<dyn Fulfillment>, Error> {
        self.fulfillment
            .get()
            .ok_or_else(|| Error::internal("shipping: store fulfillment is not wired"))
    }

    pub(crate) fn refunds(&self) -> Result<&Arc<dyn PartialRefunds>, Error> {
        self.refunds
            .get()
            .ok_or_else(|| Error::internal("shipping: store partial refunds are not wired"))
    }

    pub(crate) fn problems(&self) -> Result<&Arc<dyn OrderProblems>, Error> {
        self.problems
            .get()
            .ok_or_else(|| Error::internal("shipping: store order problems are not wired"))
    }
}

/// The value of an environment variable, empty when it is unset.
pub(crate) fn env_text(key: &str) -> anyhow::Result<String> {
    match std::env::var(key) {
        Ok(value) => Ok(value),
        Err(std::env::VarError::NotPresent) => Ok(String::new()),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("invalid {key}: not UTF-8"),
    }
}

pub(crate) fn caller(identity: &Identity, what: &str) -> Result<String, Error> {
    identity
        .user_id()
        .map(str::to_owned)
        .ok_or_else(|| Error::invalid(format!("{what} needs the caller's identity")))
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "shipping: database error");
    Error::internal("shipping: database error")
}

pub(crate) fn is_uuid_text(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

pub(crate) fn status_text(s: ShipmentStatus) -> &'static str {
    match s {
        ShipmentStatus::Awaiting => "awaiting",
        ShipmentStatus::Shipped => "shipped",
        ShipmentStatus::Delivered => "delivered",
        ShipmentStatus::Cancelled => "cancelled",
    }
}

pub(crate) fn parse_status(s: &str) -> Result<ShipmentStatus, Error> {
    match s {
        "awaiting" => Ok(ShipmentStatus::Awaiting),
        "shipped" => Ok(ShipmentStatus::Shipped),
        "delivered" => Ok(ShipmentStatus::Delivered),
        "cancelled" => Ok(ShipmentStatus::Cancelled),
        other => Err(internal(format!("unknown shipment status {other:?}"))),
    }
}

pub(crate) fn event_status(s: ShipmentStatus) -> shippingevents::Status {
    match s {
        ShipmentStatus::Awaiting => shippingevents::Status::Awaiting,
        ShipmentStatus::Shipped => shippingevents::Status::Shipped,
        ShipmentStatus::Delivered => shippingevents::Status::Delivered,
        ShipmentStatus::Cancelled => shippingevents::Status::Cancelled,
    }
}

pub(crate) async fn lock_user(conn: &mut sqlx::PgConnection, user_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('shipping.user/' || $1, 0))")
        .bind(user_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Takes the user's lock and tells whether the user still exists: `false` once `user.deleted` planted
/// the tombstone. While the lock is held no tombstone can be planted.
pub(crate) async fn lock_live_user(conn: &mut sqlx::PgConnection, user_id: &str) -> Result<bool, sqlx::Error> {
    lock_user(conn, user_id).await?;
    sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM shipping.purged_users WHERE user_id = $1)")
        .bind(user_id)
        .fetch_one(conn)
        .await
}

pub(crate) async fn emit_status(
    bus: &Bus,
    conn: &mut sqlx::PgConnection,
    order_id: &str,
    user_id: &str,
    status: ShipmentStatus,
    tracking: &str,
) -> Result<(), bus::Error> {
    let event = shippingevents::StatusChanged {
        order_id: order_id.to_owned(),
        user_id: user_id.to_owned(),
        status: event_status(status),
        tracking: tracking.to_owned(),
    };
    bus.emit_tx(bus::AnyTx::new(conn), &shippingevents::STATUS_CHANGED, &event)
        .await
}
