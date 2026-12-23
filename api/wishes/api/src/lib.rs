//! `wishesapi` — the wishes module's pure, transport-free capability contract: the products a customer
//! keeps on their list, and the alerts they asked for. The edge glue lives in `wishesrpc`.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

mod alerts;
pub use alerts::*;

/// How many products one list holds. Products that joined one family after they were added count each.
pub const MAX_WISHES: usize = 100;

/// How many products one `Wishlist::import_wishes` call names.
pub const MAX_IMPORT_PRODUCTS: usize = MAX_WISHES;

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

/// What of an import is not on the list. Each other product of the call is on it now, itself or by
/// another product of its family.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportAnswer {
    /// The products the full list has no room for, in the order of the call, as the store writes their
    /// ids. The caller keeps them.
    pub did_not_fit: Vec<String>,
    /// The ids that name no product, as they were given.
    pub unknown: Vec<String>,
}

/// A user's own list, for a signed-in customer and a guest alike. Each method takes the caller's
/// identity as the leading `Identity`.
///
/// Products of one family are one wish: a second one is not added beside the first. Families can change
/// afterwards, so a list may hold several products of one family. They stay, and removing one of them
/// removes them all.
///
/// A write asks the store for the families. When that fails the answer is `Status::Unavailable`, nothing
/// was changed and the call may be repeated.
#[rpc(prefix = "wishes")]
#[async_trait]
pub trait Wishlist: Send + Sync {
    /// The caller's list; empty for one who keeps nothing. It says nothing of the products themselves:
    /// one that is off sale or retired is still on it, and two products that joined one family later are
    /// both there. A page asks the store for their cards.
    #[http(verb = "GET", path = "/wishes/mine", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_list(&self, identity: Identity) -> Result<MyList, Error>;

    /// Puts a product on the list, on sale or not, and answers the wish that stands for its family: the
    /// product itself, or the one that was already there, whose `product_id` then differs. A repeat
    /// answers the same. A full list is `Status::Conflict`, an unknown or malformed id
    /// `Status::NotFound`, a deleted account `Status::Forbidden`.
    #[http(
        verb = "PUT",
        path = "/wishes/mine/{id}",
        auth = "user",
        success = 200,
        path_args(product_id = "id")
    )]
    #[retry_safe]
    async fn add_wish(&self, identity: Identity, product_id: String) -> Result<Wish, Error>;

    /// Takes the product and every other one of its family off the list; `Ok` also when none is on it. A
    /// product the store no longer knows is taken off alone.
    #[http(
        verb = "DELETE",
        path = "/wishes/mine/{id}",
        auth = "user",
        success = 204,
        path_args(product_id = "id")
    )]
    #[retry_safe]
    async fn remove_wish(&self, identity: Identity, product_id: String) -> Result<(), Error>;

    /// Adds the products of a list kept elsewhere, given newest first, and never removes any. They are
    /// placed before what is on the list, in their order, and when there is no room for all the first
    /// ones go in. A repeat changes nothing while the list and the families stay as they are. More than
    /// `MAX_IMPORT_PRODUCTS` ids are `Status::Invalid`, a deleted account `Status::Forbidden`. After an
    /// error the caller keeps its list and may repeat the call.
    #[http(verb = "POST", path = "/wishes/mine/import", auth = "user", success = 200)]
    #[retry_safe]
    async fn import_wishes(&self, identity: Identity, product_ids: Vec<String>) -> Result<ImportAnswer, Error>;
}

#[cfg(test)]
mod tests;
