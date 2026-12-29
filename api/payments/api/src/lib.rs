//! `paymentsapi` — the payments module's pure, transport-free capability contract: whether real money can be
//! charged here at all. The edge glue lives in `paymentsrpc`.

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Whether a payment provider is armed: set up with its secrets, so that methods can be saved and charged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub armed: bool,
}

/// The payment providers of this installation, for a page and for another module.
///
/// An error is no answer and never means "not armed", `Status::NotFound` included: a peer that does not know the
/// method gives it.
#[rpc(prefix = "payments")]
#[async_trait]
pub trait Providers: Send + Sync {
    /// Whether a provider is armed now. It says neither which one nor why there is none.
    #[http(verb = "GET", path = "/payments/provider", auth = "none", success = 200)]
    #[retry_safe]
    async fn provider_status(&self) -> Result<ProviderStatus, Error>;
}

#[cfg(test)]
mod tests;
