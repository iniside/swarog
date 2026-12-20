//! `webhooksrpc` — the webhooks domain's generated transport glue, expanded from `webhooksapi`'s
//! metadata-callback macro. `user_rpc` carries the `Client`, `register_server` and
//! `provide_remote`.
//!
//! Rule 5: reached ONLY by the `webhooks` module itself and `cmd/*` binaries, never by a domain
//! consumer, which imports `webhooksapi` to name the trait.

use opsapi::{Error, Identity};
use webhooksapi::*;

webhooksapi::webhooks_user_meta!(rpc_macro::generate_glue);
