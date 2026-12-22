//! Address book rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

const ENTRY_BASIS: &str = "shipping::address_book::check_entry caps every text field of the entry in Service::add_address and Service::update_address before the transaction opens. The \"shipping saved address …\" CapCase of the field drives both ops THEMSELVES against a pool that cannot connect, so at the cap they answer Internal and over it Invalid";

const COUNTRY_RATIONALE: &str = "a fixed shape, not free text: shipping::address::check_address admits exactly shippingapi::COUNTRY_CODE_BYTES ASCII uppercase letters before the transaction opens and answers Invalid for anything else";

/// The capped text fields of an `AddressEntry`.
const ENTRY_CAPS: [(&str, usize); 7] = [
    ("label", shippingapi::MAX_ADDRESS_LABEL_BYTES),
    ("address.recipient", shippingapi::MAX_RECIPIENT_BYTES),
    ("address.line1", shippingapi::MAX_ADDRESS_LINE_BYTES),
    ("address.line2", shippingapi::MAX_ADDRESS_LINE_BYTES),
    ("address.postal_code", shippingapi::MAX_POSTAL_CODE_BYTES),
    ("address.city", shippingapi::MAX_CITY_BYTES),
    ("address.phone", shippingapi::MAX_PHONE_BYTES),
];

/// The input policy of `shipping.addAddress`, `shipping.updateAddress` and `shipping.deleteAddress`.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, policy: InputPolicy| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, policy)
    };
    let mut rows = Vec::new();
    for method in ["shipping.addAddress", "shipping.updateAddress"] {
        for (field, cap) in ENTRY_CAPS {
            let policy = InputPolicy::Validated {
                cap,
                basis: ENTRY_BASIS,
            };
            rows.push(row(method, &format!("entry.{field}"), policy));
        }
        let policy = InputPolicy::Opaque {
            rationale: COUNTRY_RATIONALE,
        };
        rows.push(row(method, "entry.address.country", policy));
    }
    for method in ["shipping.updateAddress", "shipping.deleteAddress"] {
        let policy = InputPolicy::Opaque {
            rationale: super::SHIPPING_UUID_RATIONALE,
        };
        rows.push(row(method, "address_id", policy));
    }
    rows
}

/// `cases` with the cap cases proving the rows of [`input_policies`] after them.
pub(crate) fn with_cap_cases(mut cases: Vec<CapCase>) -> Vec<CapCase> {
    let case = |name, field: &'static str, proves| CapCase {
        name,
        cap: ENTRY_CAPS.iter().find(|(f, _)| *f == field).expect("a capped field").1,
        exact: false,
        writer: None,
        credential: None,
        proves,
        probe: Arc::new(move |len| shipping::conformance::conformance_saved_address_rejected(field, len)),
    };
    cases.extend([
        case(
            "shipping saved address label",
            "label",
            &[
                ("shipping.addAddress", "entry.label"),
                ("shipping.updateAddress", "entry.label"),
            ],
        ),
        case(
            "shipping saved address recipient",
            "address.recipient",
            &[
                ("shipping.addAddress", "entry.address.recipient"),
                ("shipping.updateAddress", "entry.address.recipient"),
            ],
        ),
        case(
            "shipping saved address line1",
            "address.line1",
            &[
                ("shipping.addAddress", "entry.address.line1"),
                ("shipping.updateAddress", "entry.address.line1"),
            ],
        ),
        case(
            "shipping saved address line2",
            "address.line2",
            &[
                ("shipping.addAddress", "entry.address.line2"),
                ("shipping.updateAddress", "entry.address.line2"),
            ],
        ),
        case(
            "shipping saved address postal code",
            "address.postal_code",
            &[
                ("shipping.addAddress", "entry.address.postal_code"),
                ("shipping.updateAddress", "entry.address.postal_code"),
            ],
        ),
        case(
            "shipping saved address city",
            "address.city",
            &[
                ("shipping.addAddress", "entry.address.city"),
                ("shipping.updateAddress", "entry.address.city"),
            ],
        ),
        case(
            "shipping saved address phone",
            "address.phone",
            &[
                ("shipping.addAddress", "entry.address.phone"),
                ("shipping.updateAddress", "entry.address.phone"),
            ],
        ),
    ]);
    cases
}
