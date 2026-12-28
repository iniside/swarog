//! Store price list rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

/// The capped text fields of `store.putPriceLists`: the name of its cap case, the cap, the field, the basis.
const PUT_FIELDS: [(&str, usize, &str, &str); 4] = [
    ("store put price lists source", storeapi::MAX_SOURCE_BYTES, "source", "store::catalog::check_feed_source is the first statement of Service::put_price_lists. The \"store put price lists source\" CapCase drives Service::put_price_lists ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store put price lists reference", storeapi::MAX_EXTERNAL_REF_BYTES, "lists.reference", "store::price_lists::check_lists, which Service::put_price_lists runs before its one statement, checks 1..=MAX_EXTERNAL_REF_BYTES bytes and refuses control characters. The \"store put price lists reference\" CapCase drives Service::put_price_lists ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store put price lists name", storeapi::MAX_PRICE_LIST_NAME_BYTES, "lists.name", "store::price_lists::check_lists, which Service::put_price_lists runs before its one statement, checks 1..=MAX_PRICE_LIST_NAME_BYTES bytes and refuses control characters. The \"store put price lists name\" CapCase drives Service::put_price_lists ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store put price lists row external ref", storeapi::MAX_EXTERNAL_REF_BYTES, "lists.rows.external_ref", "store::price_lists::check_lists runs store::catalog::check_external_ref over every row before the one statement of Service::put_price_lists. The \"store put price lists row external ref\" CapCase drives Service::put_price_lists ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
];

const CURRENCY: &str = "a fixed shape, not free text: store::price_lists::check_lists admits exactly storeapi::CURRENCY_CODE_BYTES ASCII uppercase letters before any statement and answers Invalid for anything else";

const FINISH_SOURCE: &str = "store::catalog::check_feed_source is the first statement of Service::finish_price_run. The \"store finish price run source\" CapCase drives Service::finish_price_run ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

fn wire(method: &str, field: &str) -> InputKey {
    InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure: Exposure::Wire,
    }
}

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let mut rows = vec![
        (
            wire("store.finishPriceRun", "source"),
            InputPolicy::Validated {
                cap: storeapi::MAX_SOURCE_BYTES,
                basis: FINISH_SOURCE,
            },
        ),
        (
            wire("store.putPriceLists", "lists.currency"),
            InputPolicy::Opaque { rationale: CURRENCY },
        ),
    ];
    rows.extend(PUT_FIELDS.map(|(_, cap, field, basis)| {
        (
            wire("store.putPriceLists", field),
            InputPolicy::Validated { cap, basis },
        )
    }));
    rows
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    let mut cases = vec![CapCase {
        name: "store finish price run source",
        cap: storeapi::MAX_SOURCE_BYTES,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("store.finishPriceRun", "source")],
        probe: Arc::new(store::conformance::conformance_finish_price_run_source_rejected),
    }];
    let proves: [&'static [(&'static str, &'static str)]; 4] = [
        &[("store.putPriceLists", "source")],
        &[("store.putPriceLists", "lists.reference")],
        &[("store.putPriceLists", "lists.name")],
        &[("store.putPriceLists", "lists.rows.external_ref")],
    ];
    cases.extend(
        PUT_FIELDS
            .into_iter()
            .zip(proves)
            .map(|((name, cap, field, _), proves)| CapCase {
                name,
                cap,
                exact: false,
                writer: None,
                credential: None,
                proves,
                probe: Arc::new(move |len| store::conformance::conformance_put_price_lists_field_rejected(field, len)),
            }),
    );
    cases
}
