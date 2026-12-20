//! `shippingrpc` — the shipping domain's generated transport glue, expanded from `shippingapi`'s
//! metadata-callback macros. Reached only by the `shipping` module and `cmd/*`.

use opsapi::{Error, Identity};
use shippingapi::*;

shippingapi::shipping_shipments_meta!(rpc_macro::generate_glue);
shippingapi::shipping_delivery_meta!(rpc_macro::generate_glue);
