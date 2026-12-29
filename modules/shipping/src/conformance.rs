//! Minimal factual probes consumed by `tools/conformance`. Each drives the shipping entry point
//! against a pool that cannot connect: an at-cap value passes the guard and fails later, an
//! over-cap value is `Invalid` before any statement.

use std::collections::BTreeMap;
use std::sync::Arc;

use opsapi::{Identity, Status};
use shippingapi::{Address, AddressEntry, ReturnPieces, ReturnRequest, ShipmentStatus, MAX_EMAIL_BYTES, SOURCE_ADMIN};

use async_trait::async_trait;
use opsapi::Error;
use storeapi::Orders;

use crate::admin::{ShippingAdmin, ADMIN_KEY_PREFIX, MARK_DELIVERED};
use crate::service::Service;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
const PROBE_USER: &str = "00000000-0000-4000-8000-000000000000";
const PROBE_ID: &str = "00000000-0000-4000-8000-000000000001";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime")
}

fn rejected<F, T>(call: impl FnOnce(Service) -> F) -> bool
where
    F: std::future::Future<Output = Result<T, opsapi::Error>>,
{
    refusal(call).is_some()
}

/// The text of the `Invalid` the call answers.
fn refusal<F, T>(call: impl FnOnce(Service) -> F) -> Option<String>
where
    F: std::future::Future<Output = Result<T, opsapi::Error>>,
{
    let rt = runtime();
    let svc = {
        let _guard = rt.enter();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(250))
            .connect_lazy(DEAD_DSN)
            .expect("lazy pool from a well-formed DSN");
        Service::new(pool, Arc::new(bus::Bus::new()))
    };
    let answer = rt.block_on(call(svc));
    answer.err().filter(|e| e.status == Status::Invalid).map(|e| e.msg)
}

struct UnavailableOrders;

#[async_trait]
impl Orders for UnavailableOrders {
    async fn order_owner(&self, _order_id: String) -> Result<Option<String>, Error> {
        Err(Error::new(Status::Unavailable, "orders offline"))
    }

    async fn find_order(&self, _order_id: String) -> Result<Option<storeapi::Order>, Error> {
        Err(Error::new(Status::Unavailable, "orders offline"))
    }

    async fn received_products(
        &self,
        _user_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<storeapi::ReceivedProduct>, Error> {
        Err(Error::new(Status::Unavailable, "orders offline"))
    }

    async fn family_product_ids(&self, _product_id: String) -> Result<Vec<String>, Error> {
        Err(Error::new(Status::Unavailable, "orders offline"))
    }
}

fn text(len: usize) -> String {
    "a".repeat(len)
}

fn address() -> Address {
    Address {
        recipient: "r".into(),
        line1: "l".into(),
        line2: String::new(),
        postal_code: "p".into(),
        city: "c".into(),
        country: "PL".into(),
        phone: String::new(),
    }
}

fn address_rejected(a: Address) -> bool {
    rejected(|svc| async move {
        svc.set_address(Identity::user(PROBE_USER), PROBE_ID.into(), a, None, None, None, None)
            .await
    })
}

fn record_rejected(tracking: String, idempotency_key: String) -> bool {
    rejected(|svc| async move {
        svc.record_status(
            PROBE_ID.into(),
            ShipmentStatus::Shipped,
            tracking,
            SOURCE_ADMIN.into(),
            idempotency_key,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_address_recipient_rejected(len: usize) -> bool {
    address_rejected(Address {
        recipient: text(len),
        ..address()
    })
}

#[doc(hidden)]
pub fn conformance_address_line1_rejected(len: usize) -> bool {
    address_rejected(Address {
        line1: text(len),
        ..address()
    })
}

#[doc(hidden)]
pub fn conformance_address_line2_rejected(len: usize) -> bool {
    address_rejected(Address {
        line2: text(len),
        ..address()
    })
}

#[doc(hidden)]
pub fn conformance_address_postal_code_rejected(len: usize) -> bool {
    address_rejected(Address {
        postal_code: text(len),
        ..address()
    })
}

#[doc(hidden)]
pub fn conformance_address_city_rejected(len: usize) -> bool {
    address_rejected(Address {
        city: text(len),
        ..address()
    })
}

#[doc(hidden)]
pub fn conformance_address_phone_rejected(len: usize) -> bool {
    address_rejected(Address {
        phone: text(len),
        ..address()
    })
}

/// No address of the cap's length is an email, so only the cap's own refusal counts.
#[doc(hidden)]
pub fn conformance_address_email_rejected(len: usize) -> bool {
    let email = format!("{:a>len$}", "@x.io");
    let refused = refusal(|svc| async move {
        svc.set_address(
            Identity::user(PROBE_USER),
            PROBE_ID.into(),
            address(),
            Some(email),
            None,
            None,
            None,
        )
        .await
    });
    refused.is_some_and(|text| text == format!("email must be at most {MAX_EMAIL_BYTES} bytes"))
}

#[doc(hidden)]
pub fn conformance_book_email_rejected(len: usize) -> bool {
    let email = format!("{:a>len$}", "@x.io");
    let refused = refusal(|svc| async move {
        svc.set_address_from_book(PROBE_ID.into(), PROBE_USER.into(), PROBE_ID.into(), email, "pl".into())
            .await
    });
    refused.is_some_and(|text| text == format!("email must be at most {MAX_EMAIL_BYTES} bytes"))
}

/// Without a store an order with a code within the cap is `Internal`, so only the cap answers `Invalid`.
#[doc(hidden)]
pub fn conformance_address_locker_code_rejected(len: usize) -> bool {
    rejected(|svc| async move {
        svc.set_address(
            Identity::user(PROBE_USER),
            PROBE_ID.into(),
            address(),
            None,
            None,
            Some(text(len)),
            None,
        )
        .await
    })
}

/// Without a store an order with a message within the cap is `Internal`, so only the cap answers `Invalid`.
#[doc(hidden)]
pub fn conformance_present_message_rejected(len: usize) -> bool {
    let present = shippingapi::Present {
        message: text(len),
        ..Default::default()
    };
    rejected(|svc| async move {
        svc.set_address(
            Identity::user(PROBE_USER),
            PROBE_ID.into(),
            address(),
            None,
            None,
            None,
            Some(present),
        )
        .await
    })
}

/// Whether `add_address` and `update_address` refuse an entry whose `field` is `len` bytes; the two
/// must agree.
#[doc(hidden)]
pub fn conformance_saved_address_rejected(field: &str, len: usize) -> bool {
    let mut entry = AddressEntry {
        label: String::new(),
        address: address(),
        is_default: false,
    };
    let slot = match field {
        "label" => &mut entry.label,
        "address.recipient" => &mut entry.address.recipient,
        "address.line1" => &mut entry.address.line1,
        "address.line2" => &mut entry.address.line2,
        "address.postal_code" => &mut entry.address.postal_code,
        "address.city" => &mut entry.address.city,
        "address.phone" => &mut entry.address.phone,
        other => panic!("no capped entry field {other:?}"),
    };
    *slot = text(len);
    let replaced = entry.clone();
    let added = rejected(|svc| async move { svc.add_address(Identity::user(PROBE_USER), entry).await });
    let updated = rejected(|svc| async move {
        svc.update_address(Identity::user(PROBE_USER), PROBE_ID.into(), replaced)
            .await
    });
    assert_eq!(added, updated, "{field} at {len} bytes");
    added
}

fn return_request(note_len: usize) -> ReturnRequest {
    ReturnRequest {
        lines: vec![ReturnPieces { index: 0, quantity: 1 }],
        note: Some(text(note_len)),
        ..ReturnRequest::default()
    }
}

#[doc(hidden)]
pub fn conformance_return_note_rejected(len: usize) -> bool {
    rejected(|svc| async move {
        svc.ask_return(Identity::user(PROBE_USER), PROBE_ID.into(), return_request(len))
            .await
    })
}

/// Without a source of lockers a query within the cap is `Unavailable`, so only the cap answers `Invalid`.
#[doc(hidden)]
pub fn conformance_locker_query_rejected(len: usize) -> bool {
    rejected(|svc| async move { svc.search_lockers(text(len)).await })
}

#[doc(hidden)]
pub fn conformance_record_tracking_rejected(len: usize) -> bool {
    record_rejected(text(len), "k".into())
}

#[doc(hidden)]
pub fn conformance_record_idempotency_key_rejected(len: usize) -> bool {
    record_rejected(String::new(), text(len))
}

fn delivered_rejected(input: BTreeMap<String, String>, request_id: String) -> bool {
    use controlplane::Provider;
    rejected(|svc| async move {
        ShippingAdmin::new(Arc::new(svc))
            .invoke(controlplane::InvokeCall {
                module: "shipping".into(),
                action: MARK_DELIVERED.into(),
                entity: None,
                input,
                expected_revision: None,
                reason: None,
                operator: String::new(),
                item: Some(PROBE_ID.into()),
                items: Vec::new(),
                request_id: Some(request_id),
            })
            .await
    })
}

#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    delivered_rejected([("value".to_string(), text(len))].into(), "k".into())
}

/// The status record key `admin:<request id>`, `len` bytes in all, executed through
/// `ShippingAdmin::invoke`.
#[doc(hidden)]
pub fn conformance_admin_status_key_rejected(len: usize) -> bool {
    delivered_rejected(BTreeMap::new(), text(len.saturating_sub(ADMIN_KEY_PREFIX.len())))
}

fn without_orders() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    let svc = Service::new(pool, Arc::new(bus::Bus::new()));
    svc.orders
        .set(Arc::new(UnavailableOrders) as Arc<dyn Orders>)
        .unwrap_or_else(|_| panic!("orders OnceLock set once"));
    svc
}

#[doc(hidden)]
pub async fn conformance_orders_outage() -> Result<(), Error> {
    without_orders()
        .set_address(
            Identity::user(PROBE_USER),
            PROBE_ID.into(),
            address(),
            None,
            None,
            None,
            None,
        )
        .await
        .map(|_| ())
}

#[doc(hidden)]
pub async fn conformance_return_orders_outage() -> Result<(), Error> {
    without_orders()
        .ask_return(Identity::user(PROBE_USER), PROBE_ID.into(), return_request(1))
        .await
        .map(|_| ())
}
