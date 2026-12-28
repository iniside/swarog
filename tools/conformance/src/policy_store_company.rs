//! The rows of the lookup by code and of the prices, the quote, the checkout and the orders of a company in the input policy, its cap case and the outage of
//! `companies` (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy, OutageCase, OutageClass};

const COMPANY: &str = "an opaque uuid: store::company_prices answers any id store::catalog::is_uuid_text does not admit as a company the caller may not buy for, before any call and any statement; the rest is only asked of companies.companyForBuyer, and the store's statements bind the id that answer gives";

const PRODUCTS: &str = "opaque uuids, at most storeapi::MAX_PRICED_PRODUCTS per call: store::company_prices refuses a longer list as Invalid before any call and any statement, drops every id store::catalog::is_uuid_text does not admit, and binds the rest only as lookup parameters (= ANY); an answer carries the matched product row's own id, never the caller's bytes";

const LINES: &str = "opaque uuids, at most storeapi::MAX_CART_LINES per call: store::quote::check_asked refuses a longer list as Invalid before any call and any statement, store::quote drops every id store::catalog::is_uuid_text does not admit, and binds the rest only as lookup parameters (= ANY); an answer carries the matched product row's own id, and a line that matched none only by its position";

const CODE: &str = "never read: a quote for a company refuses every code with one word, whatever its text";

const METHOD: &str = "store::quote::check_asked runs store::delivery::check_key (1..=MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens) on a named method before the company is asked for. The \"store quote company cart delivery method\" CapCase drives Service::quote_company_cart ITSELF without a `companies`, so at the cap it answers Unavailable and over it Invalid";

const CHECKOUT_COMPANY: &str = "an opaque uuid: a key that has its order only compares the id with the one the order keeps; for a fresh key store::company_prices answers any id store::catalog::is_uuid_text does not admit as a company the caller may not buy for, the rest is only asked of companies.companyForBuyer, and the order and its prices take the id that answer gives, never the caller's bytes";

const READER_COMPANY: &str = "an opaque uuid: store::company_orders answers any id store::catalog::is_uuid_text does not admit as a company whose orders the caller may not see, before any call and any statement; the rest is asked of companies.companyRole and bound, in lowercase, only as a lookup parameter, never stored or echoed";

const ORDERS_CURSOR: &str = "an opaque uuid cursor: store::catalog::decode_cursor admits only the empty string or the 36-byte hyphenated hex shape and answers Invalid(\"malformed cursor\") for anything else before any call and any statement; it is only bound as a keyset parameter, never stored or echoed";

const COMPANY_ORDER: &str = "an opaque uuid: store::company_orders answers NotFound for any id store::catalog::is_uuid_text does not admit, before any statement; a well-formed id is only bound as a lookup parameter, never stored or echoed";

const CODES: &str = "at most storeapi::MAX_ASKED_CODES per call: store::codes refuses a longer list as Invalid before any statement. A code that is empty, longer than storeapi::MAX_EXTERNAL_REF_BYTES or holds a NUL byte once trimmed is answered as one that nothing has, without a statement about it; the rest is bound only as a lookup parameter, and an answer carries the matched product row's own code and tells an asked one only by its position";

const PRICES_CALL: &str = "store.companyPrices";
const CODES_CALL: &str = "store.productsByCode";
const QUOTE_CALL: &str = "store.quoteCompanyCart";
const ORDERS_CALL: &str = "store.companyOrders";
const ORDER_CALL: &str = "store.companyOrder";
const CHECKOUT_CALL: &str = "store.startCheckout";

fn key(method: &str, field: &str) -> InputKey {
    InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure: Exposure::External,
    }
}

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let opaque = |rationale| InputPolicy::Opaque { rationale };
    let method = InputPolicy::Validated {
        cap: storeapi::MAX_DELIVERY_KEY_BYTES,
        basis: METHOD,
    };
    vec![
        (key(CHECKOUT_CALL, "company_id"), opaque(CHECKOUT_COMPANY)),
        (key(ORDERS_CALL, "company_id"), opaque(READER_COMPANY)),
        (key(ORDERS_CALL, "cursor"), opaque(ORDERS_CURSOR)),
        (key(ORDER_CALL, "company_id"), opaque(READER_COMPANY)),
        (key(ORDER_CALL, "order_id"), opaque(COMPANY_ORDER)),
        (key(PRICES_CALL, "company_id"), opaque(COMPANY)),
        (key(PRICES_CALL, "product_ids"), opaque(PRODUCTS)),
        (key(CODES_CALL, "codes"), opaque(CODES)),
        (key(QUOTE_CALL, "code"), opaque(CODE)),
        (key(QUOTE_CALL, "company_id"), opaque(COMPANY)),
        (key(QUOTE_CALL, "delivery_method"), method),
        (key(QUOTE_CALL, "lines.product_id"), opaque(LINES)),
    ]
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![CapCase {
        name: "store quote company cart delivery method",
        cap: storeapi::MAX_DELIVERY_KEY_BYTES,
        exact: false,
        writer: None,
        credential: None,
        proves: &[(QUOTE_CALL, "delivery_method")],
        probe: Arc::new(store::conformance::conformance_company_quote_delivery_method_rejected),
    }]
}

fn outage_class(answer: Result<(), opsapi::Error>) -> OutageClass {
    match answer {
        Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
        Err(error) => OutageClass::Other(format!("unexpected error status {:?}: {}", error.status, error.msg)),
        Ok(()) => OutageClass::Other("the call succeeded with its peer down".into()),
    }
}

pub(crate) fn outage_cases() -> Vec<OutageCase> {
    vec![
        OutageCase {
            name: "store company_prices over a CompanyDirectory capability that answers Unavailable",
            probe: Arc::new(|| {
                Box::pin(async { outage_class(store::conformance::conformance_companies_outage().await) })
            }),
        },
        OutageCase {
            name: "store company_orders over a CompanyDirectory capability that answers Unavailable",
            probe: Arc::new(|| {
                Box::pin(async { outage_class(store::conformance::conformance_company_orders_outage().await) })
            }),
        },
    ]
}
