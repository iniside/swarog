//! The rows of the cart quote in the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

const CODE: &str = "a fixed shape, not free text: store::promo_codes::code_of admits only 4..=32 ASCII letters, digits and hyphens, and anything else gets the answer of an unknown code without a statement about it. The code is bound only as a lookup parameter, and the quote answers it in capitals only when it matched a stored one";

const PRODUCT: &str = "opaque uuids, at most storeapi::MAX_CART_LINES per call: store::orders::check_lines refuses a longer list as Invalid before any statement, store::quote drops every id store::catalog::is_uuid_text does not admit, and binds the rest only as lookup parameters (= ANY); an answer carries the matched product row's own id, and a line that matched none only by its position";

const METHOD: &str = "store::quote runs store::delivery::check_key (1..=MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens) on a named method before any statement. The \"store quote cart delivery method\" CapCase drives Service::quote_cart ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const EXTRA: &str = "a fixed shape, not free text: store::quote binds a key only when store::delivery::check_key admits it (1..=MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens), and then only as a lookup parameter (= ANY); at most storeapi::MAX_LINE_EXTRAS per line, a longer list is Invalid before any statement. A key that matched no offer goes back only to the caller that sent it";

const EXTRA_TEXT: &str = "never bound, stored, logged or echoed: store::extra_offers::extras_for only judges it against the offer's length and characters, and the answer of a wrong one is a fixed word";

fn key(field: &str) -> InputKey {
    InputKey {
        wire_method: "store.quoteCart".to_owned(),
        wire_field_name: field.to_owned(),
        exposure: Exposure::External,
    }
}

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let cap = storeapi::MAX_DELIVERY_KEY_BYTES;
    vec![
        (key("code"), InputPolicy::Opaque { rationale: CODE }),
        (key("delivery_method"), InputPolicy::Validated { cap, basis: METHOD }),
        (key("lines.extras.key"), InputPolicy::Opaque { rationale: EXTRA }),
        (key("lines.extras.text"), InputPolicy::Opaque { rationale: EXTRA_TEXT }),
        (key("lines.product_id"), InputPolicy::Opaque { rationale: PRODUCT }),
    ]
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![CapCase {
        name: "store quote cart delivery method",
        cap: storeapi::MAX_DELIVERY_KEY_BYTES,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("store.quoteCart", "delivery_method")],
        probe: Arc::new(store::conformance::conformance_quote_delivery_method_rejected),
    }]
}
