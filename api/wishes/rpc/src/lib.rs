//! `wishesrpc` — the wishes domain's generated transport glue, expanded from `wishesapi`'s
//! metadata-callback macros. Reached only by the `wishes` module and `cmd/*`. No module requires
//! a wishes capability, so there are no `remote_factories`.

use opsapi::{Error, Identity};
use wishesapi::*;

wishesapi::wishes_wishlist_meta!(rpc_macro::generate_glue);
wishesapi::wishes_alerts_meta!(rpc_macro::generate_glue);
