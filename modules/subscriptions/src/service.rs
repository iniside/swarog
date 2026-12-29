//! What a visitor is told of the offers, and the other modules asked for that and for a start (`starting`).
//!
//! An answer that does not come is an error, never "no offer": nothing is remembered of it and the next question asks
//! again.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use accountsapi::Contacts;
use async_trait::async_trait;
use opsapi::Error;
use paymentsapi::{Providers, SavedMethods, Schedules};
use shippingapi::{Delivery, Shipments};
use sqlx::PgPool;
use storeapi::{ProductCheck, ProductKind, RecurringOrders, Storefront, MAX_CART_LINES};
use subscriptionsapi::{Offer, Offers, MAX_ASKED_PRODUCTS};
use url::Url;

use crate::offers::{active_offers, StoredOffer};

/// Whether a customer can start a subscription. While it is off visitors are told of no offer, and the operator
/// prepares them.
pub(crate) const START_OPEN: bool = false;

/// How long a visitor or a save waits for another module.
pub(crate) const ASK_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) start_open: bool,
    /// Where the links of the mails lead. Without it no mail goes and nobody can start.
    pub(crate) shop: Option<Url>,
    pub(crate) mails_per_hour: i32,
    pub(crate) bus: OnceLock<Arc<bus::Bus>>,
    pub(crate) storefront: OnceLock<Arc<dyn Storefront>>,
    pub(crate) recurring: OnceLock<Arc<dyn RecurringOrders>>,
    pub(crate) providers: OnceLock<Arc<dyn Providers>>,
    pub(crate) saved_methods: OnceLock<Arc<dyn SavedMethods>>,
    pub(crate) schedules: OnceLock<Arc<dyn Schedules>>,
    pub(crate) contacts: OnceLock<Arc<dyn Contacts>>,
    pub(crate) delivery: OnceLock<Arc<dyn Delivery>>,
    pub(crate) shipments: OnceLock<Arc<dyn Shipments>>,
}

/// What another module serves, once `init` has wired it.
pub(crate) fn wired<'a, T: ?Sized>(peer: &'a OnceLock<Arc<T>>, name: &str) -> Result<&'a Arc<T>, Error> {
    peer.get()
        .ok_or_else(|| Error::internal(format!("subscriptions: {name} is not wired")))
}

impl Service {
    pub(crate) fn new(pool: PgPool, start_open: bool) -> Service {
        Service {
            pool,
            start_open,
            shop: None,
            mails_per_hour: crate::sending::DEFAULT_PER_HOUR,
            bus: OnceLock::new(),
            storefront: OnceLock::new(),
            recurring: OnceLock::new(),
            providers: OnceLock::new(),
            saved_methods: OnceLock::new(),
            schedules: OnceLock::new(),
            contacts: OnceLock::new(),
            delivery: OnceLock::new(),
            shipments: OnceLock::new(),
        }
    }

    /// Whether a customer can start a subscription here.
    pub(crate) fn open(&self) -> bool {
        self.start_open && self.shop.is_some()
    }

    pub(crate) fn storefront(&self) -> Result<&Arc<dyn Storefront>, Error> {
        wired(&self.storefront, "store")
    }

    /// Whether a payment provider is armed.
    pub(crate) async fn armed(&self, within: Duration) -> Result<bool, Error> {
        let asked = async { wired(&self.providers, "payments")?.provider_status().await };
        Ok(answer("payments", within, asked).await?.armed)
    }

    /// The products `store` knows of `ids`, on sale or not, by id.
    pub(crate) async fn products(
        &self,
        ids: &[String],
        within: Duration,
    ) -> Result<HashMap<String, ProductCheck>, Error> {
        let asked = async {
            let store = self.storefront()?;
            let calls = ids
                .chunks(MAX_CART_LINES)
                .map(|some| store.check_products(some.to_vec()));
            futures::future::try_join_all(calls).await
        };
        let known = answer("store", within, asked).await?;
        Ok(known.into_iter().flatten().map(|p| (p.product_id.clone(), p)).collect())
    }

    /// Fails unless the product is a physical one. `store` sells no other kind, so an offer is judged once, when it is
    /// switched on; the pattern stops compiling when `store` gets a second kind.
    pub(crate) async fn is_physical(&self, id: &str) -> Result<(), Error> {
        let asked = async { self.storefront()?.get_product(id.to_owned()).await };
        let ProductKind::Physical = answer("store", ASK_TIMEOUT, asked).await?.product.kind;
        Ok(())
    }

    /// The ones of `stored` that can be bought now. A sold-out product keeps its offer: a delivery waits for stock.
    async fn sellable(&self, stored: Vec<StoredOffer>) -> Result<Vec<Offer>, Error> {
        if stored.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<String> = stored.iter().map(|o| o.product_id.clone()).collect();
        let (armed, products) = tokio::try_join!(self.armed(ASK_TIMEOUT), self.products(&ids, ASK_TIMEOUT))?;
        if !armed {
            return Ok(Vec::new());
        }
        let on_sale = |o: &StoredOffer| products.get(&o.product_id).is_some_and(|p| p.on_sale);
        Ok(stored
            .into_iter()
            .filter(on_sale)
            .filter(|o| !o.rhythms.is_empty())
            .map(|o| Offer {
                product_id: o.product_id,
                discount_percent: o.discount_percent,
                rhythms: o.rhythms,
            })
            .collect())
    }
}

#[async_trait]
impl Offers for Service {
    async fn list_offers(&self, product_ids: Vec<String>) -> Result<Vec<Offer>, Error> {
        if product_ids.len() > MAX_ASKED_PRODUCTS {
            return Err(Error::invalid(format!(
                "at most {MAX_ASKED_PRODUCTS} products per call"
            )));
        }
        if !self.open() {
            return Ok(Vec::new());
        }
        let stored = active_offers(&self.pool, &product_ids).await.map_err(internal)?;
        self.sellable(stored).await
    }
}

/// What `peer` answered. Every failure is `Unavailable`: a `NotFound` of a process that does not know the call yet must
/// not pass for an answer of this one.
pub(crate) async fn answer<T>(
    peer: &str,
    within: Duration,
    asked: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    let answer = tokio::time::timeout(within, asked)
        .await
        .unwrap_or_else(|_| Err(Error::unavailable("no answer in time")));
    answer.map_err(|e| {
        tracing::warn!(error = %e, peer, "subscriptions: a question was not answered");
        Error::unavailable(format!("subscriptions: {peer} did not answer; try again later"))
    })
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "subscriptions: database error");
    Error::internal("subscriptions: database error")
}
