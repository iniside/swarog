//! Probes for `tools/conformance`: each drives the module against a pool that cannot connect.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use controlplane::{InvokeCall, Provider};
use opsapi::{Error, Identity, Status};
use paymentsapi::{ProviderStatus, Providers};
use subscriptionsapi::{NewSubscription, Subscribing};

use crate::admin::{SubscriptionsAdmin, FIELD_DISCOUNT, SET_OFFER};
use crate::service::{Service, ASK_TIMEOUT, START_OPEN};

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

struct UnavailableProviders;

#[async_trait]
impl Providers for UnavailableProviders {
    async fn provider_status(&self) -> Result<ProviderStatus, Error> {
        Err(Error::unavailable("peer offline"))
    }
}

fn service() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Service::new(pool, START_OPEN)
}

/// Whether a discount of `len` bytes is refused as invalid.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let admin = {
        let _guard = rt.enter();
        SubscriptionsAdmin::new(Arc::new(service()))
    };
    let call = InvokeCall {
        module: "subscriptions".into(),
        action: SET_OFFER.into(),
        entity: None,
        input: BTreeMap::from([(FIELD_DISCOUNT.to_string(), "1".repeat(len))]),
        expected_revision: Some(0),
        reason: None,
        operator: String::new(),
        item: Some("a-product".into()),
        items: Vec::new(),
        request_id: None,
    };
    matches!(rt.block_on(admin.invoke(call)), Err(e) if e.status == Status::Invalid)
}

/// Whether a provider is armed asked of a `payments` that answers Unavailable: an error, never "not armed".
#[doc(hidden)]
pub async fn conformance_payments_outage() -> Result<(), Error> {
    let svc = service();
    let _ = svc.providers.set(Arc::new(UnavailableProviders) as Arc<dyn Providers>);
    svc.armed(ASK_TIMEOUT).await.map(|_| ())
}

/// Whether a start under a key of `len` bytes is refused as invalid. At the cap it is refused as not open.
#[doc(hidden)]
pub fn conformance_start_key_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let asked = async {
        let wish = NewSubscription {
            quantity: 1,
            language: "en".into(),
            ..Default::default()
        };
        service()
            .start_subscription(Identity::user("a-person"), "k".repeat(len), wish)
            .await
    };
    matches!(rt.block_on(asked), Err(e) if e.status == Status::Invalid)
}
