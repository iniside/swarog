//! The `ACCOUNTS_SHOP_*` settings a fleet gives accounts for the shop's session routes, which exist
//! only where they are set.

use std::collections::BTreeMap;

/// The shop session routes of a local monolith, which serves the shop at `/kovan/`: the public
/// client `ACCOUNTS_DEV_SEED` makes, the monolith's own origins and those of the Vite dev server of
/// `UILayout/shop`. The `Proof` monolith gets none of them, so it serves none of the routes.
pub(crate) const DEV_SHOP_SESSION_ENV: [(&str, &str); 3] = [
    ("ACCOUNTS_SHOP_CLIENT_ID", "dev-game"),
    (
        "ACCOUNTS_SHOP_ORIGINS",
        "http://localhost:8080,http://127.0.0.1:8080,http://localhost:5173,http://127.0.0.1:5173",
    ),
    ("ACCOUNTS_SHOP_BASE_URL", "http://localhost:8080/kovan/"),
];

/// The one page origin the split `Proof` accounts-svc lets call the shop's session routes: the
/// front door's own. `tools/splitproof`'s `[SU*]` checks send it as `Origin`.
pub const PROOF_SHOP_ORIGIN: &str = crate::split_gateway_origin!();

/// The shop session routes of the split `Proof` accounts-svc, for the same client as
/// [`DEV_SHOP_SESSION_ENV`]. No process of that fleet serves the page at the base URL: it only
/// names the address in mailed links.
pub(crate) const PROOF_SHOP_SESSION_ENV: [(&str, &str); 3] = [
    ("ACCOUNTS_SHOP_CLIENT_ID", "dev-game"),
    ("ACCOUNTS_SHOP_ORIGINS", PROOF_SHOP_ORIGIN),
    (
        "ACCOUNTS_SHOP_BASE_URL",
        concat!(crate::split_gateway_origin!(), "/kovan/"),
    ),
];

/// Drops every shop session key, by prefix, so none from an operator's shell reaches a `Proof` fleet.
pub(crate) fn clear_shop_session_env(env: &mut BTreeMap<String, String>) {
    env.retain(|key, _| !key.starts_with("ACCOUNTS_SHOP_"));
}
