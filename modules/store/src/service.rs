use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use bus::Bus;
use companiesapi::CompanyDirectory;
use giftcardsapi::Cards;
use paymentsapi::{Charges, Payouts};
use sqlx::PgPool;
use tokio::sync::Semaphore;

use opsapi::{Error, Identity};

use crate::listing;
use crate::payments::Providers;
use crate::promo_rule::DEFAULT_SMALLEST_PAYABLE;
use crate::return_url::ReturnOrigins;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) bus: Arc<Bus>,
    pub(crate) providers: RwLock<Providers>,
    pub(crate) auto_refund_after: Option<Duration>,
    pub(crate) return_origins: RwLock<ReturnOrigins>,
    pub(crate) listing_reads: Arc<Semaphore>,
    /// The smallest total of an order with a promo code or a product set, in minor units.
    pub(crate) smallest_payable: i64,
    pub(crate) companies: OnceLock<Arc<dyn CompanyDirectory>>,
    pub(crate) charges: OnceLock<Arc<dyn Charges>>,
    pub(crate) payouts: OnceLock<Arc<dyn Payouts>>,
    /// Set at `init`; no order asks it yet.
    pub(crate) cards: OnceLock<Arc<dyn Cards>>,
}

impl Service {
    pub(crate) fn new(pool: PgPool, bus: Arc<Bus>, auto_refund_after: Option<Duration>) -> Service {
        Service {
            listing_reads: Arc::new(Semaphore::new(share_of(&pool, listing::MAX_READS))),
            pool,
            bus,
            providers: RwLock::new(Providers::default()),
            auto_refund_after,
            return_origins: RwLock::new(ReturnOrigins::default()),
            smallest_payable: DEFAULT_SMALLEST_PAYABLE,
            companies: OnceLock::new(),
            charges: OnceLock::new(),
            payouts: OnceLock::new(),
            cards: OnceLock::new(),
        }
    }

    pub fn set_return_origins(&self, origins: ReturnOrigins) {
        if let Ok(mut slot) = self.return_origins.write() {
            *slot = origins;
        }
    }
}

/// How many of the pool's connections one kind of read may use, at most `most`: one always stays for
/// the other work of the process, unless the pool has only one.
pub(crate) fn share_of(pool: &PgPool, most: u32) -> usize {
    let spare = pool.options().get_max_connections().saturating_sub(1);
    spare.clamp(1, most) as usize
}

pub(crate) fn caller(identity: &Identity, what: &str) -> Result<String, Error> {
    identity
        .user_id()
        .map(str::to_owned)
        .ok_or_else(|| Error::invalid(format!("{what} needs the caller's identity")))
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "store: database error");
    Error::internal("store: database error")
}

/// The SQLSTATE and constraint of a database error, when it is one.
pub(crate) fn db_code(e: &sqlx::Error) -> Option<(String, Option<String>)> {
    match e {
        sqlx::Error::Database(db) => Some((
            db.code().map(|c| c.into_owned()).unwrap_or_default(),
            db.constraint().map(str::to_owned),
        )),
        _ => None,
    }
}
