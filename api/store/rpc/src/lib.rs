//! `storerpc` — the store domain's generated transport glue, expanded from `storeapi`'s
//! metadata-callback macros. Reached only by the `store` module and `cmd/*`.

use opsapi::{Error, Identity};
use storeapi::*;

storeapi::store_storefront_meta!(rpc_macro::generate_glue);
storeapi::store_catalog_feed_meta!(rpc_macro::generate_glue);
storeapi::store_orders_meta!(rpc_macro::generate_glue);
storeapi::store_fulfillment_meta!(rpc_macro::generate_glue);
