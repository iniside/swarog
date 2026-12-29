//! `shipping` — the delivery address and the shipment of a store order. `set_address` checks
//! ownership through `storeapi::Orders` and creates the `awaiting` shipment; `record_status`
//! moves it forward only, and `delivered` queues a fulfil job whose worker reports to
//! `storeapi::Fulfillment` outside the status transaction. `store.order_paid` marks an order
//! listable, `store.order_refunded` cancels an unshipped shipment, and `user.deleted` plants a
//! tombstone the shared `user-purge` sweep drains, deleting addresses and keeping status rows. The
//! address book (`saved_addresses`) is the user's own list; an order keeps a copy of its address.
//! `Shipments::set_address_from_book` copies an entry of the book to an order for a caller without the person, by the write of
//! `set_address` (`book_address`).
//! An order's email (`order_emails`) is part of its address: written and deleted with it, and read
//! only through the wire-only `Shipments::address_for`. The language of its mails (`order_languages`) is
//! written and deleted the same way. `order_mail_jobs` holds the mails owed to the customer; while order mail is on
//! a worker reads each order from `storeapi::Orders` and hands its mail to `mail`, at most so many in an hour
//! (`order_mail_quota`). `returns` holds what customers ask to send back of a delivered order, at most
//! `SHIPPING_RETURN_DAYS` days after the delivery; a refund or a chargeback of the whole order stops an open one, and an
//! operator moves it on from the admin (`returns_operator`). The refund of a received one (`return_refunds`) is asked
//! for by a worker through `storeapi::PartialRefunds`, and `store.partial_refund_settled` tells how it ended. The mails
//! about a return have jobs of their own (`return_mail_jobs`, `return_notice_jobs`) and go out as those of an order do (`mail_job`),
//! and so does the one mail that `store.order_short_of_stock` brings (`short_mail_jobs`).
//! Parcel lockers come from the provider `SHIPPING_POINTS_PROVIDER` names, none when it is unset (`points`). An order whose
//! delivery method is a locker takes the locker's address (`order_lockers`) and keeps it once it is paid or `address_for`
//! gave it to the ERP (`handed_lockers`); both rows go with the address (`order_locker`).
//! An order can be a present (`order_presents`): told with the address, deleted with it, and kept as it is once the order is
//! paid or `address_for` gave it to the ERP (`handed_orders`, `present`).
//! A shipped order with a number gets a parcel (`parcels`) in the transaction that records either, while a carrier is set
//! (`carrier`). `SHIPPING_CARRIER_PROVIDER` names it, none when it is unset; `fake` is a pretended one (`carrier_fake`).
//! A worker asks it about the parcels that are due (`parcel_worker`) and records a delivery it tells of; the sweep deletes the
//! parcels of a deleted user.
//! A customer's choice about an order with a problem passes here to `storeapi::OrderProblems` unless the parcel was sent.

mod address;
mod address_book;
mod admin;
mod book_address;
mod capabilities;
mod carrier;
mod carrier_fake;
pub mod conformance;
mod fulfil;
mod mail_job;
mod order_locker;
mod order_mail;
mod order_mail_extras;
mod order_mail_send;
mod order_mail_text;
mod parcel_worker;
mod parcels;
mod parcels_schema;
mod points;
mod points_fake;
mod present;
mod problem_choice;
mod projection;
mod return_extras;
mod return_mail;
mod return_mail_text;
mod return_notice;
mod return_refund_worker;
mod return_refunds;
mod return_refunds_schema;
mod returns;
mod returns_operator;
mod returns_schema;
mod service;
mod shipment;
mod short_mail;
mod short_mail_text;
mod status;
mod worker;

pub use fulfil::FULFILLER;
pub(crate) use service::Service;

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Ddl, Module};
use shippingapi::{Delivery, Shipments};
use storeapi::{Fulfillment, OrderProblems, Orders, PartialRefunds};

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS shipping;

CREATE TABLE IF NOT EXISTS shipping.shipments (
	order_id   text        CONSTRAINT shipments_pkey PRIMARY KEY CHECK (octet_length(order_id) BETWEEN 1 AND 128),
	user_id    text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	status     text        NOT NULL CHECK (status IN ('awaiting', 'shipped', 'delivered', 'cancelled')),
	tracking   text        NOT NULL DEFAULT '' CHECK (octet_length(tracking) <= 128),
	created_at timestamptz NOT NULL DEFAULT now(),
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS shipping.addresses (
	order_id    text        CONSTRAINT addresses_pkey PRIMARY KEY REFERENCES shipping.shipments (order_id),
	recipient   text        NOT NULL,
	line1       text        NOT NULL,
	line2       text        NOT NULL,
	postal_code text        NOT NULL,
	city        text        NOT NULL,
	country     text        NOT NULL,
	phone       text        NOT NULL,
	updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS shipping.order_emails (
	order_id text CONSTRAINT order_emails_pkey PRIMARY KEY REFERENCES shipping.addresses (order_id) ON DELETE CASCADE,
	email    text NOT NULL CHECK (octet_length(email) BETWEEN 1 AND 320)
);

CREATE TABLE IF NOT EXISTS shipping.order_languages (
	order_id text CONSTRAINT order_languages_pkey PRIMARY KEY REFERENCES shipping.addresses (order_id) ON DELETE CASCADE,
	language text NOT NULL CHECK (octet_length(language) BETWEEN 1 AND 16)
);

CREATE TABLE IF NOT EXISTS shipping.saved_addresses (
	id          text        CONSTRAINT saved_addresses_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	user_id     text        NOT NULL,
	label       text        NOT NULL,
	recipient   text        NOT NULL,
	line1       text        NOT NULL,
	line2       text        NOT NULL,
	postal_code text        NOT NULL,
	city        text        NOT NULL,
	country     text        NOT NULL,
	phone       text        NOT NULL,
	is_default  boolean     NOT NULL,
	created_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE IF NOT EXISTS shipping.status_records (
	order_id        text        NOT NULL REFERENCES shipping.shipments (order_id),
	idempotency_key text        NOT NULL,
	status          text        NOT NULL,
	tracking        text        NOT NULL,
	source          text        NOT NULL,
	created_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT status_records_pkey PRIMARY KEY (order_id, idempotency_key)
);

CREATE TABLE IF NOT EXISTS shipping.order_facts (
	order_id    text        CONSTRAINT order_facts_pkey PRIMARY KEY,
	paid_at     timestamptz,
	refunded_at timestamptz
);

CREATE TABLE IF NOT EXISTS shipping.fulfil_jobs (
	id              text        CONSTRAINT fulfil_jobs_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	order_id        text        NOT NULL REFERENCES shipping.shipments (order_id),
	state           text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'done', 'parked')),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT fulfil_jobs_order_key UNIQUE (order_id)
);

CREATE TABLE IF NOT EXISTS shipping.order_mail_jobs (
	order_id        text        NOT NULL,
	kind            text        NOT NULL CHECK (kind IN ('paid', 'shipped', 'delivered', 'refunded')),
	user_id         text        NOT NULL,
	state           text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'sent', 'closed')),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT order_mail_jobs_pkey PRIMARY KEY (order_id, kind)
);

CREATE TABLE IF NOT EXISTS shipping.order_mail_quota (
	id                boolean     CONSTRAINT order_mail_quota_pkey PRIMARY KEY CHECK (id),
	window_started_at timestamptz NOT NULL,
	mails             integer     NOT NULL
);

CREATE TABLE IF NOT EXISTS shipping.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);
"#;

#[derive(Default)]
pub struct ShippingModule {
    svc: OnceLock<Arc<Service>>,
    workers: Mutex<Vec<worker::Worker>>,
}

impl ShippingModule {
    pub fn new() -> ShippingModule {
        ShippingModule::default()
    }

    pub(crate) fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("shipping.register must run before init/migrate")
            .clone()
    }
}

#[async_trait]
impl Module for ShippingModule {
    fn name(&self) -> &str {
        "shipping"
    }

    fn requires(&self) -> Vec<String> {
        vec!["store".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("shipping requires a DB pool"))?
            .clone();
        let mut svc = Service::new(pool, ctx.bus().clone());
        svc.return_days = returns::return_days_from_env()?;
        svc.points = points::Points::from_env()?;
        svc.carrier = carrier::Carrier::from_env(&svc.pool)?;
        let svc = Arc::new(svc);
        if let Some(settings) = order_mail::OrderMail::from_env()? {
            let _ = svc.order_mail.set(settings);
        }
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("shipping.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Shipments>(shippingapi::shipments_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Delivery>(shippingapi::delivery_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("shipping requires a DB pool"))?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .sql(order_locker::ORDER_LOCKERS_DDL)
            .sql(present::PRESENTS_DDL)
            .sql(returns_schema::RETURNS_DDL)
            .sql(return_refunds_schema::RETURN_REFUNDS_DDL)
            .sql(return_mail::RETURN_MAIL_DDL)
            .sql(return_notice::RETURN_NOTICE_DDL)
            .sql(short_mail::SHORT_MAIL_DDL)
            .sql(parcels_schema::PARCELS_DDL)
            .sql(carrier_fake::FAKE_CARRIER_DDL)
            .index(
                "shipping.shipments_user_created_idx",
                "CREATE INDEX shipments_user_created_idx ON shipping.shipments (user_id, created_at DESC, order_id DESC)",
            )
            .index(
                "shipping.saved_addresses_user_idx",
                "CREATE INDEX saved_addresses_user_idx ON shipping.saved_addresses (user_id, created_at, id)",
            )
            .index(
                "shipping.saved_addresses_default_idx",
                "CREATE UNIQUE INDEX saved_addresses_default_idx ON shipping.saved_addresses (user_id) WHERE is_default",
            )
            .index(
                "shipping.fulfil_jobs_due_idx",
                "CREATE INDEX fulfil_jobs_due_idx ON shipping.fulfil_jobs (next_attempt_at) WHERE state = 'pending'",
            )
            .index(
                "shipping.order_mail_jobs_due_idx",
                "CREATE INDEX order_mail_jobs_due_idx ON shipping.order_mail_jobs (next_attempt_at) WHERE state = 'pending'",
            )
            .index(
                "shipping.order_mail_jobs_user_idx",
                "CREATE INDEX order_mail_jobs_user_idx ON shipping.order_mail_jobs (user_id)",
            )
            .index(
                "shipping.returns_order_idx",
                "CREATE INDEX returns_order_idx ON shipping.returns (order_id, created_at)",
            )
            .index(
                "shipping.returns_user_idx",
                "CREATE INDEX returns_user_idx ON shipping.returns (user_id)",
            )
            .index(
                "shipping.return_refunds_due_idx",
                "CREATE INDEX return_refunds_due_idx ON shipping.return_refunds (next_attempt_at) \
                  WHERE state IN ('asking', 'asked', 'parked')",
            )
            .index(
                "shipping.return_mail_jobs_due_idx",
                "CREATE INDEX return_mail_jobs_due_idx ON shipping.return_mail_jobs (next_attempt_at) WHERE state = 'pending'",
            )
            .index(
                "shipping.return_notice_jobs_due_idx",
                "CREATE INDEX return_notice_jobs_due_idx ON shipping.return_notice_jobs (next_attempt_at) \
                  WHERE state = 'pending'",
            )
            .index(
                "shipping.short_mail_jobs_due_idx",
                "CREATE INDEX short_mail_jobs_due_idx ON shipping.short_mail_jobs (next_attempt_at) WHERE state = 'pending'",
            )
            .index(
                "shipping.short_mail_jobs_user_idx",
                "CREATE INDEX short_mail_jobs_user_idx ON shipping.short_mail_jobs (user_id)",
            )
            .index(
                "shipping.parcels_current_idx",
                "CREATE UNIQUE INDEX parcels_current_idx ON shipping.parcels (order_id) WHERE replaced_at IS NULL",
            )
            .index(
                "shipping.parcels_order_idx",
                "CREATE INDEX parcels_order_idx ON shipping.parcels (order_id)",
            )
            .index(
                "shipping.parcels_due_idx",
                "CREATE INDEX parcels_due_idx ON shipping.parcels (next_ask_at) WHERE next_ask_at IS NOT NULL",
            )
            .index(
                "shipping.parcels_attention_idx",
                "CREATE INDEX parcels_attention_idx ON shipping.parcels (order_id) \
                  WHERE replaced_at IS NULL AND seen_at IS NULL \
                    AND (state = 'returned' OR gave_up_at IS NOT NULL OR doubted_at IS NOT NULL)",
            )
            .index(
                "shipping.purged_users_pending_idx",
                "CREATE INDEX purged_users_pending_idx ON shipping.purged_users (user_id) WHERE swept_at IS NULL",
            )
            .run()
            .await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let _ = svc
            .orders
            .set(ctx.registry().require::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY));
        let _ = svc.fulfillment.set(
            ctx.registry()
                .require::<dyn Fulfillment>(storeapi::fulfillment_rpc::REGISTRY_KEY),
        );
        let _ = svc.refunds.set(
            ctx.registry()
                .require::<dyn PartialRefunds>(storeapi::partial_refunds_rpc::REGISTRY_KEY),
        );
        let _ = svc.problems.set(
            ctx.registry()
                .require::<dyn OrderProblems>(storeapi::order_problems_rpc::REGISTRY_KEY),
        );

        let payments = svc.clone();
        ctx.bus().on_tx(
            projection::ORDER_PAID_SUB,
            &storeevents::ORDER_PAID,
            move |mut delivery, e: storeevents::OrderPaid| {
                let payments = payments.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    payments.on_order_paid(conn, &e).await
                })
            },
        );

        let refunds = svc.clone();
        ctx.bus().on_tx(
            projection::ORDER_REFUNDED_SUB,
            &storeevents::ORDER_REFUNDED,
            move |mut delivery, e: storeevents::OrderRefunded| {
                let refunds = refunds.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    refunds.on_order_refunded(conn, &e).await
                })
            },
        );

        let parts = svc.clone();
        ctx.bus().on_tx(
            return_refunds::REFUND_SETTLED_SUB,
            &storeevents::PARTIAL_REFUND_SETTLED,
            move |mut delivery, e: storeevents::PartialRefundSettled| {
                let parts = parts.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    parts.on_refund_settled(conn, &e).await
                })
            },
        );

        let shorts = svc.clone();
        ctx.bus().on_tx(
            short_mail::ORDER_SHORT_SUB,
            &storeevents::ORDER_SHORT_OF_STOCK,
            move |mut delivery, e: storeevents::OrderShortOfStock| {
                let shorts = shorts.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    shorts.on_order_short(conn, &e).await
                })
            },
        );

        ctx.bus().on_tx(
            projection::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            move |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    projection::plant_purged_user(conn, &e.user_id).await
                })
            },
        );

        let sweeper: Arc<dyn bus::TxHandler> = Arc::new(projection::PurgeSweepHandler { svc: svc.clone() });
        ctx.bus()
            .on_tx_raw(projection::PURGE_SWEEP_SUB, schedulerevents::FIRED.topic(), sweeper);

        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::ShippingAdmin::new(svc.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        for op in shippingapi::delivery_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                shippingrpc::shipments_rpc::register_server(server, svc.clone());
                shippingrpc::delivery_rpc::register_server(server, svc);
            }),
        );
        ctx.contribute(
            opsapi::DESCRIBE_SLOT,
            opsapi::DescribeManifest::concat([
                shippingrpc::shipments_rpc::describe(),
                shippingrpc::delivery_rpc::describe(),
            ]),
        );
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let mut workers = Vec::new();
        if svc.order_mail.get().is_some() {
            let mails = svc.clone();
            workers.push(worker::Worker::spawn("order mail", move || {
                let svc = mails.clone();
                async move { svc.drain_mails::<order_mail::ClaimedMail>(fulfil::WORKER_BATCH).await }
            }));
            let mails = svc.clone();
            workers.push(worker::Worker::spawn("return mail", move || {
                let svc = mails.clone();
                async move {
                    svc.drain_mails::<return_mail::ClaimedReturnMail>(fulfil::WORKER_BATCH)
                        .await
                }
            }));
            let mails = svc.clone();
            workers.push(worker::Worker::spawn("return notice", move || {
                let svc = mails.clone();
                async move {
                    svc.drain_mails::<return_notice::ClaimedNotice>(fulfil::WORKER_BATCH)
                        .await
                }
            }));
            let mails = svc.clone();
            workers.push(worker::Worker::spawn("short mail", move || {
                let svc = mails.clone();
                async move {
                    svc.drain_mails::<short_mail::ClaimedShortMail>(fulfil::WORKER_BATCH)
                        .await
                }
            }));
        }
        let refunds = svc.clone();
        workers.push(worker::Worker::spawn("return refund", move || {
            let svc = refunds.clone();
            async move { svc.drain_return_refunds(fulfil::WORKER_BATCH).await }
        }));
        if svc.carrier.name().is_some() {
            let parcels = svc.clone();
            let chores = Arc::new(parcel_worker::Chores::default());
            workers.push(worker::Worker::spawn("parcel", move || {
                let (svc, chores) = (parcels.clone(), chores.clone());
                async move { svc.follow_parcels(&chores).await }
            }));
        }
        workers.push(worker::Worker::spawn("fulfil", move || {
            let svc = svc.clone();
            async move { svc.drain_fulfil_jobs(fulfil::WORKER_BATCH).await }
        }));
        *self.workers.lock().unwrap() = workers;
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let workers = std::mem::take(&mut *self.workers.lock().unwrap());
        futures::future::join_all(workers.into_iter().map(worker::Worker::stop)).await;
        Ok(())
    }
}

#[cfg(test)]
mod address_book_tests;
#[cfg(test)]
mod book_address_tests;
#[cfg(test)]
mod email_tests;
#[cfg(test)]
mod order_locker_tests;
#[cfg(test)]
mod order_mail_send_tests;
#[cfg(test)]
mod order_mail_tests;
#[cfg(test)]
mod order_mail_text_tests;
#[cfg(test)]
mod parcel_delivery_tests;
#[cfg(test)]
mod parcel_read_tests;
#[cfg(test)]
mod parcel_worker_tests;
#[cfg(test)]
mod parcels_tests;
#[cfg(test)]
mod present_tests;
#[cfg(test)]
mod return_extras_tests;
#[cfg(test)]
mod return_mail_tests;
#[cfg(test)]
mod return_mail_text_tests;
#[cfg(test)]
mod return_notice_tests;
#[cfg(test)]
mod return_refunds_tests;
#[cfg(test)]
mod returns_tests;
#[cfg(test)]
mod shipment_tests;
#[cfg(test)]
mod short_mail_tests;
#[cfg(test)]
mod status_tests;
#[cfg(test)]
mod tests;
