//! `opinionsrpc` — the opinions domain's generated transport glue, expanded from `opinionsapi`'s
//! metadata-callback macros. Reached only by the `opinions` module and `cmd/*`. No module requires
//! an opinions capability, so there are no `remote_factories`.

use opinionsapi::*;
use opsapi::{Error, Identity};

opinionsapi::opinions_author_meta!(rpc_macro::generate_glue);
opinionsapi::opinions_reviews_meta!(rpc_macro::generate_glue);
