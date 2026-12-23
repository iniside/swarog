//! `wishesapi` — the wishes module's pure, transport-free capability contract: the products a customer
//! keeps on their list. The edge glue lives in `wishesrpc`.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// How many products one list holds.
pub const MAX_WISHES: usize = 100;

/// A product the caller keeps. `added_at` is RFC 3339 in UTC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wish {
    pub product_id: String,
    pub added_at: String,
}

/// The caller's list, the newest wish first, at most `MAX_WISHES`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyList {
    pub items: Vec<Wish>,
}

/// A user's own list, for a signed-in customer and a guest alike. Each method takes the caller's
/// identity as the leading `Identity`.
#[rpc(prefix = "wishes")]
#[async_trait]
pub trait Wishlist: Send + Sync {
    /// The caller's list; empty for one who keeps nothing. It says nothing of the products themselves:
    /// one that is off sale or retired is still on it, and two products that joined one family later are
    /// both there. A page asks the store for their cards.
    #[http(verb = "GET", path = "/wishes/mine", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_list(&self, identity: Identity) -> Result<MyList, Error>;
}

#[cfg(test)]
mod tests;
