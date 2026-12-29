//! The `ACCOUNTS_SHOP_*` settings a fleet gives accounts for the shop's session routes, which exist
//! only where they are set, the shop's address that turns on the order mail of shipping, the alerts of wishes, the
//! invitations of companies, the mails of subscriptions and those with a gift card, the source of parcel lockers and the carrier.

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

/// The shop the order mails of a local monolith link to: the one it serves itself.
pub(crate) const DEV_ORDER_MAIL_ENV: (&str, &str) = (
    crate::fleet_env::SHIPPING_SHOP_BASE_URL_ENV,
    "http://localhost:8080/kovan/",
);

/// The shop the order mails of the split `Proof` shipping-svc link to; no process of that fleet serves it.
pub(crate) const PROOF_ORDER_MAIL_ENV: (&str, &str) = (
    crate::fleet_env::SHIPPING_SHOP_BASE_URL_ENV,
    concat!(crate::split_gateway_origin!(), "/kovan/"),
);

/// The shop the alerts of a local monolith link to: the one it serves itself.
pub(crate) const DEV_ALERTS_ENV: (&str, &str) = (crate::fleet_env::WISHES_SHOP_BASE_URL_ENV, DEV_ORDER_MAIL_ENV.1);

/// The shop the alerts of the split `Proof` wishes-svc link to; no process of that fleet serves it.
pub(crate) const PROOF_ALERTS_ENV: (&str, &str) = (crate::fleet_env::WISHES_SHOP_BASE_URL_ENV, PROOF_ORDER_MAIL_ENV.1);

/// The shop the invitations of a local monolith link to: the one it serves itself.
pub(crate) const DEV_INVITATIONS_ENV: (&str, &str) =
    (crate::fleet_env::COMPANIES_SHOP_BASE_URL_ENV, DEV_ORDER_MAIL_ENV.1);

/// The shop the invitations of the split `Proof` companies-svc link to; no process of that fleet serves it.
pub(crate) const PROOF_INVITATIONS_ENV: (&str, &str) =
    (crate::fleet_env::COMPANIES_SHOP_BASE_URL_ENV, PROOF_ORDER_MAIL_ENV.1);

/// The shop the mails about subscriptions of a local monolith link to: the one it serves itself.
pub(crate) const DEV_SUBSCRIPTIONS_ENV: (&str, &str) =
    (crate::fleet_env::SUBSCRIPTIONS_SHOP_BASE_URL_ENV, DEV_ORDER_MAIL_ENV.1);

/// The shop the mails of the split `Proof` subscriptions-svc link to; no process of that fleet serves it.
pub(crate) const PROOF_SUBSCRIPTIONS_ENV: (&str, &str) = (
    crate::fleet_env::SUBSCRIPTIONS_SHOP_BASE_URL_ENV,
    PROOF_ORDER_MAIL_ENV.1,
);

/// The shop the mails with a gift card of a local monolith link to: the one it serves itself.
pub(crate) const DEV_GIFTCARDS_ENV: (&str, &str) =
    (crate::fleet_env::GIFTCARDS_SHOP_BASE_URL_ENV, DEV_ORDER_MAIL_ENV.1);

/// The shop the mails of the split `Proof` giftcards-svc link to; no process of that fleet serves it.
pub(crate) const PROOF_GIFTCARDS_ENV: (&str, &str) =
    (crate::fleet_env::GIFTCARDS_SHOP_BASE_URL_ENV, PROOF_ORDER_MAIL_ENV.1);

/// Where the shipping of every fleet has its parcel lockers from (`shipping::points::PROVIDER_ENV`): invented ones.
pub(crate) const POINTS_PROVIDER_ENV: (&str, &str) = ("SHIPPING_POINTS_PROVIDER", "fake");

/// The carrier a local monolith asks about its parcels: the pretended one, which moves them by itself.
pub(crate) const DEV_CARRIER_ENV: (&str, &str) = (crate::fleet_env::SHIPPING_CARRIER_PROVIDER_ENV, "fake");

/// The carrier of the split `Proof` shipping-svc: the pretended one, which moves a parcel only by a click, because a
/// check there has an operator deliver an order by hand.
pub(crate) const PROOF_CARRIER_ENV: [(&str, &str); 2] = [
    DEV_CARRIER_ENV,
    (crate::fleet_env::SHIPPING_FAKE_CARRIER_STEP_SECONDS_ENV, "0"),
];

/// Drops every shop key of accounts, shipping, wishes, companies, subscriptions and giftcards and the alert, invitation, approval and
/// subscription mail settings, by prefix, the days to ask for a return, the two settings of the carrier and the smallest total
/// of an order with a promo code, so none from an operator's shell reaches a `Proof` fleet.
pub(crate) fn clear_shop_env(env: &mut BTreeMap<String, String>) {
    env.retain(|key, _| {
        !key.starts_with("ACCOUNTS_SHOP_")
            && !key.starts_with("SHIPPING_SHOP_")
            && !key.starts_with("WISHES_SHOP_")
            && !key.starts_with("WISHES_ALERT_")
            && !key.starts_with("COMPANIES_SHOP_")
            && !key.starts_with("COMPANIES_INVITATION_")
            && !key.starts_with("COMPANIES_APPROVAL_")
            && !key.starts_with("SUBSCRIPTIONS_SHOP_")
            && !key.starts_with("SUBSCRIPTIONS_MAILS_")
            && !key.starts_with("GIFTCARDS_SHOP_")
            && key.as_str() != crate::fleet_env::SHIPPING_RETURN_DAYS_ENV
            && key.as_str() != crate::fleet_env::SHIPPING_CARRIER_PROVIDER_ENV
            && key.as_str() != crate::fleet_env::SHIPPING_FAKE_CARRIER_STEP_SECONDS_ENV
            && key.as_str() != crate::fleet_env::STORE_SMALLEST_PAYABLE_ENV
    });
}
