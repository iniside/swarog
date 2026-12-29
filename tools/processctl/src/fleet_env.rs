//! The environment a launcher passes on from its own shell: to builds, to every service, and the settings an
//! operator may override in a fleet.

pub const BUILD_ENV_ALLOWLIST: &[&str] = &[
    "ALL_PROXY",
    "APPDATA",
    "CARGO_HOME",
    "CARGO_HTTP_CAINFO",
    "CARGO_HTTP_PROXY",
    "CARGO_NET_GIT_FETCH_WITH_CLI",
    "CARGO_TARGET_DIR",
    "COMSPEC",
    "DEVELOPER_DIR",
    "GIT_SSL_CAINFO",
    "HOME",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "PATH",
    "PATHEXT",
    "RUSTFLAGS",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "RUSTUP_HOME",
    "SDKROOT",
    "SSL_CERT_DIR",
    "SSL_CERT_FILE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USERPROFILE",
    "WINDIR",
    "all_proxy",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

pub const SERVICE_ENV_ALLOWLIST: &[&str] = &[
    "COMSPEC",
    "HOME",
    "PATH",
    "PATHEXT",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USERPROFILE",
    "WINDIR",
];

/// The accounts credential-provider configuration an operator may hand a fleet.
/// `runtime_environment` is allowlist-filtered, so a value absent from this list is a
/// value `EPIC_*`/`GOOGLE_*` in the operator's shell can never reach accounts with.
pub(crate) const ACCOUNTS_OVERRIDEABLE_ENV: &[&str] = &[
    "ACCOUNTS_DEV_SEED",
    "ACCOUNTS_OPEN_REGISTRATION",
    "ACCOUNTS_COOKIE_SECURE",
    "TRUSTED_PROXY_CIDRS",
    "ACCOUNTS_SIGNING_KEK",
    "ACCOUNTS_OIDC_ISSUER",
    "ACCOUNTS_SHOP_CLIENT_ID",
    "ACCOUNTS_SHOP_ORIGINS",
    "ACCOUNTS_SHOP_BASE_URL",
    "ACCOUNTS_SHOP_VERIFICATION_MAILS_PER_HOUR",
    "EPIC_CLIENT_ID",
    "EPIC_JWKS_URL",
    "EPIC_ISSUER_PREFIX",
    "EPIC_CLIENT_SECRET",
    "EPIC_REDIRECT_URI",
    "EPIC_AUTHORIZE_URL",
    "EPIC_TOKEN_URL",
    "GOOGLE_CLIENT_IDS",
    "GOOGLE_JWKS_URL",
    "GOOGLE_CLIENT_SECRET",
    "GOOGLE_OAUTH_CLIENT_ID",
    "GOOGLE_REDIRECT_URI",
    "GOOGLE_AUTHORIZE_URL",
    "GOOGLE_TOKEN_URL",
];

/// The shop's public address, which turns order mail on (`shipping::order_mail::SHOP_BASE_URL_ENV`, spelled
/// out here because a tool does not depend on a module crate).
pub(crate) const SHIPPING_SHOP_BASE_URL_ENV: &str = "SHIPPING_SHOP_BASE_URL";
/// The shop's public address, without which wishes takes no alert (`wishes::alerts::SHOP_BASE_URL_ENV`).
pub(crate) const WISHES_SHOP_BASE_URL_ENV: &str = "WISHES_SHOP_BASE_URL";
/// The shop's public address, without which companies invites nobody and mails nothing about
/// requests for approval (`companies::invite_mail::SHOP_BASE_URL_ENV`).
pub(crate) const COMPANIES_SHOP_BASE_URL_ENV: &str = "COMPANIES_SHOP_BASE_URL";
/// The shop's public address, without which subscriptions mails nothing and nobody can start one
/// (`subscriptions::sending::SHOP_BASE_URL_ENV`).
pub(crate) const SUBSCRIPTIONS_SHOP_BASE_URL_ENV: &str = "SUBSCRIPTIONS_SHOP_BASE_URL";
/// How many mails about subscriptions the deployment sends in an hour.
pub(crate) const SUBSCRIPTIONS_MAILS_PER_HOUR_ENV: &str = "SUBSCRIPTIONS_MAILS_PER_HOUR";
/// The shop's public address, without which giftcards mails no card (`giftcards::issuing::SHOP_BASE_URL_ENV`).
pub(crate) const GIFTCARDS_SHOP_BASE_URL_ENV: &str = "GIFTCARDS_SHOP_BASE_URL";
/// How many invitations to companies the deployment mails in an hour.
pub(crate) const COMPANIES_INVITATION_MAILS_PER_HOUR_ENV: &str = "COMPANIES_INVITATION_MAILS_PER_HOUR";
/// How many mails about requests for approval the deployment sends in an hour.
pub(crate) const COMPANIES_APPROVAL_MAILS_PER_HOUR_ENV: &str = "COMPANIES_APPROVAL_MAILS_PER_HOUR";
/// How many order mails the deployment sends in an hour.
pub(crate) const SHIPPING_SHOP_MAILS_PER_HOUR_ENV: &str = "SHIPPING_SHOP_MAILS_PER_HOUR";
/// How many days after the delivery a customer can ask for a return.
pub(crate) const SHIPPING_RETURN_DAYS_ENV: &str = "SHIPPING_RETURN_DAYS";
/// The carrier that shipping asks about parcels (`shipping::carrier::PROVIDER_ENV`).
pub(crate) const SHIPPING_CARRIER_PROVIDER_ENV: &str = "SHIPPING_CARRIER_PROVIDER";
/// The seconds between two steps of a parcel of the pretended carrier, 0 for only by a click.
pub(crate) const SHIPPING_FAKE_CARRIER_STEP_SECONDS_ENV: &str = "SHIPPING_FAKE_CARRIER_STEP_SECONDS";
/// The smallest total of an order with a promo code.
pub(crate) const STORE_SMALLEST_PAYABLE_ENV: &str = "STORE_SMALLEST_PAYABLE";
/// The key payments seals the secrets of its providers under (`payments::SECRETS_KEK_ENV`).
pub(crate) const PAYMENTS_SECRETS_KEK_ENV: &str = "PAYMENTS_SECRETS_KEK";
/// The `Proof` fleets' value of [`PAYMENTS_SECRETS_KEK_ENV`]: base64 of `swarog-proof-payments-kek-32byte`.
pub(crate) const PROOF_PAYMENTS_SECRETS_KEK: &str = "c3dhcm9nLXByb29mLXBheW1lbnRzLWtlay0zMmJ5dGU=";
/// The seconds between two reads of a product somebody waits for.
pub(crate) const WISHES_ALERT_READ_SECONDS_ENV: &str = "WISHES_ALERT_READ_SECONDS";
/// How many days an open alert waits.
pub(crate) const WISHES_ALERT_DAYS_ENV: &str = "WISHES_ALERT_DAYS";
/// Whether the alert mails go out.
pub(crate) const WISHES_ALERT_MAILS_ENV: &str = "WISHES_ALERT_MAILS";
/// How many alert mails the deployment sends in an hour.
pub(crate) const WISHES_ALERT_MAILS_PER_HOUR_ENV: &str = "WISHES_ALERT_MAILS_PER_HOUR";

/// Every `MAIL_*` key an operator's shell may reach `mail-svc` with — the SOLE source
/// list for both the split `mail-svc` and (composed below into
/// [`MONOLITH_OVERRIDEABLE_ENV`]) the monolith, so a new mail knob added here reaches
/// both topologies by construction rather than by remembering to edit two lists.
pub(crate) const MAIL_OVERRIDEABLE_ENV: &[&str; 10] = &[
    "MAIL_PROVIDER",
    "MAIL_FROM",
    "MAIL_SEND_TIMEOUT_MS",
    "MAIL_MAX_ATTEMPTS",
    "MAIL_SMTP_HOST",
    "MAIL_SMTP_PORT",
    "MAIL_SMTP_USERNAME",
    "MAIL_SMTP_PASSWORD",
    "MAIL_SMTP_TLS",
    "MAIL_RETENTION_DAYS",
];

/// The monolith's twin of [`ACCOUNTS_OVERRIDEABLE_ENV`] plus the process-wide knobs
/// other than mail's — one process hosts accounts, so the provider keys are read from
/// the same env map. [`MONOLITH_OVERRIDEABLE_ENV`] appends [`MAIL_OVERRIDEABLE_ENV`] to
/// this at compile time, so the mail keys themselves are written out exactly once.
const MONOLITH_BASE_ENV: &[&str; 51] = &[
    "APIKEYS_DEV_SEED",
    "ACCOUNTS_DEV_SEED",
    "ACCOUNTS_OPEN_REGISTRATION",
    "ACCOUNTS_COOKIE_SECURE",
    "ACCOUNTS_SIGNING_KEK",
    "ACCOUNTS_OIDC_ISSUER",
    "ACCOUNTS_SHOP_CLIENT_ID",
    "ACCOUNTS_SHOP_ORIGINS",
    "ACCOUNTS_SHOP_BASE_URL",
    "ACCOUNTS_SHOP_VERIFICATION_MAILS_PER_HOUR",
    "INVENTORY_DEV_GRANT",
    "WALLET_DEV_SEED",
    "ADMIN_COOKIE_SECURE",
    "TRUSTED_PROXY_CIDRS",
    "NOTIFICATIONS_RETENTION_DAYS",
    "EPIC_CLIENT_ID",
    "EPIC_JWKS_URL",
    "EPIC_ISSUER_PREFIX",
    "EPIC_CLIENT_SECRET",
    "EPIC_REDIRECT_URI",
    "EPIC_AUTHORIZE_URL",
    "EPIC_TOKEN_URL",
    "GOOGLE_CLIENT_IDS",
    "GOOGLE_JWKS_URL",
    "GOOGLE_CLIENT_SECRET",
    "GOOGLE_OAUTH_CLIENT_ID",
    "GOOGLE_REDIRECT_URI",
    "GOOGLE_AUTHORIZE_URL",
    "GOOGLE_TOKEN_URL",
    "ADMIN_DEPLOYMENT_NAME",
    // store registers the fake payment provider only when this is set, so `devctl up monolith`
    // reaches it through the operator's shell exactly as the split `store-svc` does.
    "STORE_SECRETS_KEK",
    STORE_SMALLEST_PAYABLE_ENV,
    SHIPPING_SHOP_BASE_URL_ENV,
    SHIPPING_SHOP_MAILS_PER_HOUR_ENV,
    SHIPPING_RETURN_DAYS_ENV,
    SHIPPING_CARRIER_PROVIDER_ENV,
    SHIPPING_FAKE_CARRIER_STEP_SECONDS_ENV,
    WISHES_SHOP_BASE_URL_ENV,
    WISHES_ALERT_READ_SECONDS_ENV,
    WISHES_ALERT_DAYS_ENV,
    WISHES_ALERT_MAILS_ENV,
    WISHES_ALERT_MAILS_PER_HOUR_ENV,
    COMPANIES_SHOP_BASE_URL_ENV,
    COMPANIES_INVITATION_MAILS_PER_HOUR_ENV,
    COMPANIES_APPROVAL_MAILS_PER_HOUR_ENV,
    SUBSCRIPTIONS_SHOP_BASE_URL_ENV,
    SUBSCRIPTIONS_MAILS_PER_HOUR_ENV,
    GIFTCARDS_SHOP_BASE_URL_ENV,
    PAYMENTS_SECRETS_KEK_ENV,
    // cmd/server hands these to `demos/shop`, which serves the built storefront app at `/kovan/`.
    "SHOP_APP_DIR",
    "SHOP_APP_API_KEY",
];

/// Concatenates [`MONOLITH_BASE_ENV`] (51 keys) and [`MAIL_OVERRIDEABLE_ENV`] (10 keys)
/// at compile time into [`MONOLITH_OVERRIDEABLE_ENV_ARR`] — const generics cannot
/// express `N + M` as an array length on stable Rust (no `generic_const_exprs`), so this
/// is monomorphic to the two callers' concrete sizes rather than generic; a length
/// mismatch at either input is a compile error here, never a silent truncation.
const fn concat_env_51_10(a: &[&'static str; 51], b: &[&'static str; 10]) -> [&'static str; 61] {
    let mut out = [""; 61];
    let mut i = 0;
    while i < 51 {
        out[i] = a[i];
        i += 1;
    }
    let mut j = 0;
    while j < 10 {
        out[51 + j] = b[j];
        j += 1;
    }
    out
}

const MONOLITH_OVERRIDEABLE_ENV_ARR: [&str; 61] = concat_env_51_10(MONOLITH_BASE_ENV, MAIL_OVERRIDEABLE_ENV);
pub(crate) const MONOLITH_OVERRIDEABLE_ENV: &[&str] = &MONOLITH_OVERRIDEABLE_ENV_ARR;
