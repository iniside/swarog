//! Store listing rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

type Row = (&'static str, usize, &'static str, &'static str);

const TEXTS: [Row; 5] = [
    ("store list families filter category source", storeapi::MAX_SOURCE_BYTES, "filter.categories.source", "store::listing::Question::new checks 1..=MAX_SOURCE_BYTES bytes and refuses control characters before any statement; the value is only compared with stored ones, never stored or bound. The \"store list families filter category source\" CapCase drives Service::list_families ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store list families filter category reference", storeapi::MAX_CATEGORY_REF_BYTES, "filter.categories.reference", "store::listing::Question::new checks 1..=MAX_CATEGORY_REF_BYTES bytes and refuses control characters before any statement; the value is only compared with stored ones, never stored or bound. The \"store list families filter category reference\" CapCase drives Service::list_families ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store list families filter axis", storeapi::MAX_AXIS_BYTES, "filter.axes.axis", "store::listing::Question::new checks 1..=MAX_AXIS_BYTES bytes and refuses control characters before any statement; the value is only compared with stored ones, never stored or bound. The \"store list families filter axis\" CapCase drives Service::list_families ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store list families filter axis value", storeapi::MAX_AXIS_VALUE_BYTES, "filter.axes.values", "store::listing::Question::new checks 1..=MAX_AXIS_VALUE_BYTES bytes and refuses control characters before any statement; the value is only compared with stored ones, never stored or bound. The \"store list families filter axis value\" CapCase drives Service::list_families ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store list families query", storeapi::MAX_QUERY_BYTES, "query", "store::search::parse, which Question::new calls, refuses more than MAX_QUERY_BYTES bytes or MAX_QUERY_WORDS words before any statement; the words are only compared with stored ones, never stored or bound, and a suggestion made of the unchanged ones goes back to the same caller. The \"store list families query\" CapCase drives Service::list_families ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
];

const CURSOR: &str = "a cursor of one of two shapes. Without a filter, a sort or a query store::catalog::decode_cursor admits only the empty string or a 36-byte hyphenated hex id, which is only bound as a keyset parameter. With one, store::listing::Question::decode admits at most MAX_CURSOR_BYTES bytes holding the digest of that very question, the last family's id and, in a price order, a currency of three uppercase letters and an integer price, in the order by rating two integers or, for a query without an order, a rank of 0 or 1; it is only compared in memory. Anything else, a cursor of another question included, is Invalid before any statement, and nothing of it is stored or echoed";

const CURRENCY: &str = "a fixed shape, not free text: store::listing::Question::new admits exactly storeapi::CURRENCY_CODE_BYTES ASCII uppercase letters and answers Invalid for anything else before any statement; the code is only compared with stored ones";

const SORT: &str = "a closed vocabulary, not free text: storeapi::FamilySort is an enum, so the request decode refuses any other value";

fn key(field: &str) -> InputKey {
    InputKey {
        wire_method: "store.listFamilies".to_owned(),
        wire_field_name: field.to_owned(),
        exposure: Exposure::External,
    }
}

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let mut rows = vec![
        (key("cursor"), InputPolicy::Opaque { rationale: CURSOR }),
        (key("filter.currency"), InputPolicy::Opaque { rationale: CURRENCY }),
        (key("sort"), InputPolicy::Opaque { rationale: SORT }),
    ];
    rows.extend(TEXTS.map(|(_, cap, field, basis)| (key(field), InputPolicy::Validated { cap, basis })));
    rows
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    let proves: [&'static [(&'static str, &'static str)]; 5] = [
        &[("store.listFamilies", "filter.categories.source")],
        &[("store.listFamilies", "filter.categories.reference")],
        &[("store.listFamilies", "filter.axes.axis")],
        &[("store.listFamilies", "filter.axes.values")],
        &[("store.listFamilies", "query")],
    ];
    TEXTS
        .into_iter()
        .zip(proves)
        .map(|((name, cap, field, _), proves)| CapCase {
            name,
            cap,
            exact: false,
            writer: None,
            credential: None,
            proves,
            probe: Arc::new(move |len| store::conformance::conformance_list_families_rejected(field, len)),
        })
        .collect()
}
