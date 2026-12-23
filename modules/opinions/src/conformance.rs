//! Minimal factual probes consumed by `tools/conformance`. Each drives `Author::save_review` over a
//! `store` that answers Unavailable: an at-cap value passes the guard and fails at the purchase, an
//! over-cap value is `Invalid` before it. The `cp.invoke` one presses a button of `OpinionsAdmin` over a
//! pool that cannot connect.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use controlplane::{InvokeCall, Provider};
use opinionsapi::{Author, ReviewDraft};
use opsapi::{Error, Identity, Status};
use storeapi::Orders;

use crate::admin::{action_of, OpinionsAdmin, FIELD_VERSION, MODULE};
use crate::moderate::ReviewMove;
use crate::service::Service;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
const PROBE_USER: &str = "00000000-0000-4000-8000-000000000000";
const PROBE_ID: &str = "00000000-0000-4000-8000-000000000001";

fn offline<T>() -> Result<T, Error> {
    Err(Error::unavailable("orders offline"))
}

struct UnavailableOrders;

#[async_trait]
impl Orders for UnavailableOrders {
    async fn order_owner(&self, _order_id: String) -> Result<Option<String>, Error> {
        offline()
    }

    async fn find_order(&self, _order_id: String) -> Result<Option<storeapi::Order>, Error> {
        offline()
    }

    async fn received_products(
        &self,
        _user_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<storeapi::ReceivedProduct>, Error> {
        offline()
    }

    async fn family_product_ids(&self, _product_id: String) -> Result<Vec<String>, Error> {
        offline()
    }
}

fn draft() -> ReviewDraft {
    ReviewDraft {
        stars: 5,
        text: String::new(),
        signature: "s".into(),
        language: "en".into(),
    }
}

fn dead_service() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Service::new(pool)
}

async fn save(review: ReviewDraft) -> Result<(), Error> {
    let svc = dead_service();
    let _ = svc.orders.set(Arc::new(UnavailableOrders) as Arc<dyn Orders>);
    svc.save_review(Identity::user(PROBE_USER), PROBE_ID.into(), review)
        .await
        .map(|_| ())
}

fn invalid<T>(call: impl std::future::Future<Output = Result<T, Error>>) -> bool {
    let answer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime")
        .block_on(call);
    matches!(answer, Err(e) if e.status == Status::Invalid)
}

fn rejected(review: ReviewDraft) -> bool {
    invalid(save(review))
}

#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let input = [
        (FIELD_VERSION.to_string(), "1".to_string()),
        ("value".to_string(), "a".repeat(len)),
    ];
    invalid(async move {
        OpinionsAdmin::new(Arc::new(dead_service()))
            .invoke(InvokeCall {
                module: MODULE.into(),
                action: action_of(ReviewMove::Show).into(),
                entity: None,
                input: BTreeMap::from(input),
                expected_revision: Some(0),
                reason: None,
                operator: "probe".into(),
                item: Some(PROBE_ID.into()),
                items: Vec::new(),
                request_id: None,
            })
            .await
    })
}

/// A text of `len` bytes in as few characters as they fit in, so the cap in bytes decides and not the
/// one in characters.
#[doc(hidden)]
pub fn conformance_review_text_rejected(len: usize) -> bool {
    let text = "\u{1f600}".repeat(len / 4) + &"a".repeat(len % 4);
    rejected(ReviewDraft { text, ..draft() })
}

#[doc(hidden)]
pub fn conformance_review_signature_rejected(len: usize) -> bool {
    rejected(ReviewDraft {
        signature: "a".repeat(len),
        ..draft()
    })
}

#[doc(hidden)]
pub async fn conformance_orders_outage() -> Result<(), Error> {
    save(draft()).await
}
