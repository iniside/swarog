//! The factual probe `tools/conformance` consumes.

use std::sync::Arc;

use accountsapi::{Directory, UserSummary};
use async_trait::async_trait;
use opsapi::Error;

use crate::service::Service;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
const PROBE_ID: &str = "00000000-0000-4000-8000-000000000001";

struct UnavailableDirectory;

#[async_trait]
impl Directory for UnavailableDirectory {
    async fn users_by_id(&self, _ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        Err(Error::unavailable("peer offline"))
    }

    async fn find_by_handle(&self, _handle: String) -> Result<Option<UserSummary>, Error> {
        Err(Error::unavailable("peer offline"))
    }
}

/// Adding a buyer over an `accounts` that answers Unavailable: an error, never "no such account".
#[doc(hidden)]
pub async fn conformance_accounts_outage() -> Result<(), Error> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    let svc = Service::new(pool);
    let _ = svc.accounts.set(Arc::new(UnavailableDirectory) as Arc<dyn Directory>);
    svc.add_buyer(PROBE_ID, PROBE_ID).await.map(|_| ())
}
