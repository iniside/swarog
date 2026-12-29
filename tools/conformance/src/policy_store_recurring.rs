//! Rows of the input policy and cap cases of the store's recurring orders (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

const PRICE_CALL: &str = "store.recurringPrice";
const OPEN_CALL: &str = "store.openRecurringOrder";
const CHARGE_CALL: &str = "store.chargeRecurringOrder";
const GIVE_UP_CALL: &str = "store.giveUpRecurringOrder";
const METHOD_FIELD: &str = "cart.delivery_method";

const METHOD_BASIS: &str = "store::recurring::check_cart runs store::delivery::check_key (1..=MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens) before the pool is asked for a connection. The \"store recurring price delivery method\" and \"store open recurring order delivery method\" CapCases drive the two calls themselves against a pool that cannot connect, so at the cap they answer Internal and over it Invalid";
const PRODUCT_RATIONALE: &str = "a product id matched only by equality against store.products.id (= ANY); one that names no product is answered as not on sale, and the stored order line carries the matched product row's own id, never the caller's bytes";

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, policy| {
        (
            InputKey {
                wire_method: method.to_owned(),
                wire_field_name: field.to_owned(),
                exposure: Exposure::Wire,
            },
            policy,
        )
    };
    let method = || InputPolicy::Validated {
        cap: storeapi::MAX_DELIVERY_KEY_BYTES,
        basis: METHOD_BASIS,
    };
    let product = || InputPolicy::Opaque {
        rationale: PRODUCT_RATIONALE,
    };
    vec![
        row(PRICE_CALL, METHOD_FIELD, method()),
        row(PRICE_CALL, "cart.product_id", product()),
        row(OPEN_CALL, METHOD_FIELD, method()),
        row(OPEN_CALL, "cart.product_id", product()),
        row(
            OPEN_CALL,
            "key",
            InputPolicy::Validated {
                cap: storeapi::MAX_IDEMPOTENCY_KEY_BYTES,
                basis: "store::orders::check_idempotency_key checks the key is 1..=MAX_IDEMPOTENCY_KEY_BYTES bytes in Service::open_recurring_order before the transaction opens. The \"store open recurring order key\" CapCase drives it ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid",
            },
        ),
        row(
            OPEN_CALL,
            "user_id",
            InputPolicy::Validated {
                cap: store::conformance::MAX_PERSON_BYTES,
                basis: "Service::open_recurring_order checks the user id is 1..=store::recurring::MAX_PERSON_BYTES bytes before the transaction opens. The \"store open recurring order user\" CapCase drives it ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid",
            },
        ),
        row(
            CHARGE_CALL,
            "order_id",
            InputPolicy::Opaque {
                rationale: "an order id matched only by equality against store.orders.id joined with store.recurring_orders; store.begin_recurring_charge writes rows only after it found that order, and one that matches none answers RecurringCharge::UnknownOrder",
            },
        ),
        row(
            CHARGE_CALL,
            "method_id",
            InputPolicy::Validated {
                cap: store::conformance::MAX_METHOD_ID_BYTES,
                basis: "Service::charge_recurring_order checks the method id is 1..=store::recurring_charges::MAX_METHOD_ID_BYTES bytes before the pool is asked for a connection. The \"store charge recurring order method\" CapCase drives it ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid",
            },
        ),
        row(
            GIVE_UP_CALL,
            "order_id",
            InputPolicy::Opaque {
                rationale: "an order id matched only by equality against store.orders.id joined with store.recurring_orders; one that matches no recurring order answers RecurringGiveUp::UnknownOrder and nothing is written, so only an existing order's own id is ever stored",
            },
        ),
    ]
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    let case = |name, cap, proves, prices: bool, field: &'static str| CapCase {
        name,
        cap,
        exact: false,
        writer: None,
        credential: None,
        proves,
        probe: Arc::new(move |len| store::conformance::conformance_recurring_field_rejected(prices, field, len)),
    };
    let of_method = storeapi::MAX_DELIVERY_KEY_BYTES;
    vec![
        case(
            "store recurring price delivery method",
            of_method,
            &[(PRICE_CALL, METHOD_FIELD)],
            true,
            METHOD_FIELD,
        ),
        case(
            "store open recurring order delivery method",
            of_method,
            &[(OPEN_CALL, METHOD_FIELD)],
            false,
            METHOD_FIELD,
        ),
        case(
            "store open recurring order key",
            storeapi::MAX_IDEMPOTENCY_KEY_BYTES,
            &[(OPEN_CALL, "key")],
            false,
            "key",
        ),
        case(
            "store open recurring order user",
            store::conformance::MAX_PERSON_BYTES,
            &[(OPEN_CALL, "user_id")],
            false,
            "user_id",
        ),
        CapCase {
            name: "store charge recurring order method",
            cap: store::conformance::MAX_METHOD_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[(CHARGE_CALL, "method_id")],
            probe: Arc::new(store::conformance::conformance_charged_method_rejected),
        },
    ]
}
