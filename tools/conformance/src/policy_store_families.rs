//! Store family rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

/// The input policy of the family fields of `store.upsertProducts`.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |field: &str, cap: usize, basis: &'static str| {
        (
            InputKey {
                wire_method: "store.upsertProducts".to_owned(),
                wire_field_name: field.to_owned(),
                exposure: Exposure::Wire,
            },
            InputPolicy::Validated { cap, basis },
        )
    };
    vec![
        row("decls.group.reference", storeapi::MAX_GROUP_REF_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_GROUP_REF_BYTES bytes and refuses control characters. The \"store upsert products group reference\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.group.name", storeapi::MAX_GROUP_NAME_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_GROUP_NAME_BYTES bytes and refuses control characters. The \"store upsert products group name\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.axes.axis", storeapi::MAX_AXIS_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_AXIS_BYTES bytes and refuses control characters. The \"store upsert products axes axis\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.axes.value", storeapi::MAX_AXIS_VALUE_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_AXIS_VALUE_BYTES bytes and refuses control characters. The \"store upsert products axes value\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.axes.axis_label.pl", storeapi::MAX_AXIS_LABEL_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_AXIS_LABEL_BYTES bytes and refuses control characters. The \"store upsert products axes axis label pl\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.axes.axis_label.en", storeapi::MAX_AXIS_LABEL_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_AXIS_LABEL_BYTES bytes and refuses control characters. The \"store upsert products axes axis label en\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.axes.value_label.pl", storeapi::MAX_AXIS_LABEL_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_AXIS_LABEL_BYTES bytes and refuses control characters. The \"store upsert products axes value label pl\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.axes.value_label.en", storeapi::MAX_AXIS_LABEL_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_AXIS_LABEL_BYTES bytes and refuses control characters. The \"store upsert products axes value label en\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.category.reference", storeapi::MAX_CATEGORY_REF_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_CATEGORY_REF_BYTES bytes and refuses control characters. The \"store upsert products category reference\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.category.name.pl", storeapi::MAX_CATEGORY_NAME_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_CATEGORY_NAME_BYTES bytes and refuses control characters. The \"store upsert products category name pl\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.category.name.en", storeapi::MAX_CATEGORY_NAME_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_CATEGORY_NAME_BYTES bytes and refuses control characters. The \"store upsert products category name en\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.texts.title.pl", storeapi::MAX_LOCAL_TITLE_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_LOCAL_TITLE_BYTES bytes and refuses control characters. The \"store upsert products texts title pl\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.texts.title.en", storeapi::MAX_LOCAL_TITLE_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_LOCAL_TITLE_BYTES bytes and refuses control characters. The \"store upsert products texts title en\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.texts.description.pl", storeapi::MAX_LOCAL_DESCRIPTION_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_LOCAL_DESCRIPTION_BYTES bytes and refuses control characters other than newline and tab. The \"store upsert products texts description pl\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
        row("decls.texts.description.en", storeapi::MAX_LOCAL_DESCRIPTION_BYTES, "store::families::check_decl, which store::catalog::check_decls runs over every decl in Service::upsert before the transaction opens, checks 1..=MAX_LOCAL_DESCRIPTION_BYTES bytes and refuses control characters other than newline and tab. The \"store upsert products texts description en\" CapCase drives Service::upsert_products ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ]
}

/// The cap cases proving the rows of [`input_policies`].
pub(crate) fn cap_cases() -> Vec<CapCase> {
    let case = |name, cap, field: &'static str, proves| CapCase {
        name,
        cap,
        exact: false,
        writer: None,
        credential: None,
        proves,
        probe: Arc::new(move |len| store::conformance::conformance_upsert_family_field_rejected(field, len)),
    };
    vec![
        case(
            "store upsert products group reference",
            storeapi::MAX_GROUP_REF_BYTES,
            "group.reference",
            &[("store.upsertProducts", "decls.group.reference")],
        ),
        case(
            "store upsert products group name",
            storeapi::MAX_GROUP_NAME_BYTES,
            "group.name",
            &[("store.upsertProducts", "decls.group.name")],
        ),
        case(
            "store upsert products axes axis",
            storeapi::MAX_AXIS_BYTES,
            "axes.axis",
            &[("store.upsertProducts", "decls.axes.axis")],
        ),
        case(
            "store upsert products axes value",
            storeapi::MAX_AXIS_VALUE_BYTES,
            "axes.value",
            &[("store.upsertProducts", "decls.axes.value")],
        ),
        case(
            "store upsert products axes axis label pl",
            storeapi::MAX_AXIS_LABEL_BYTES,
            "axes.axis_label.pl",
            &[("store.upsertProducts", "decls.axes.axis_label.pl")],
        ),
        case(
            "store upsert products axes axis label en",
            storeapi::MAX_AXIS_LABEL_BYTES,
            "axes.axis_label.en",
            &[("store.upsertProducts", "decls.axes.axis_label.en")],
        ),
        case(
            "store upsert products axes value label pl",
            storeapi::MAX_AXIS_LABEL_BYTES,
            "axes.value_label.pl",
            &[("store.upsertProducts", "decls.axes.value_label.pl")],
        ),
        case(
            "store upsert products axes value label en",
            storeapi::MAX_AXIS_LABEL_BYTES,
            "axes.value_label.en",
            &[("store.upsertProducts", "decls.axes.value_label.en")],
        ),
        case(
            "store upsert products category reference",
            storeapi::MAX_CATEGORY_REF_BYTES,
            "category.reference",
            &[("store.upsertProducts", "decls.category.reference")],
        ),
        case(
            "store upsert products category name pl",
            storeapi::MAX_CATEGORY_NAME_BYTES,
            "category.name.pl",
            &[("store.upsertProducts", "decls.category.name.pl")],
        ),
        case(
            "store upsert products category name en",
            storeapi::MAX_CATEGORY_NAME_BYTES,
            "category.name.en",
            &[("store.upsertProducts", "decls.category.name.en")],
        ),
        case(
            "store upsert products texts title pl",
            storeapi::MAX_LOCAL_TITLE_BYTES,
            "texts.title.pl",
            &[("store.upsertProducts", "decls.texts.title.pl")],
        ),
        case(
            "store upsert products texts title en",
            storeapi::MAX_LOCAL_TITLE_BYTES,
            "texts.title.en",
            &[("store.upsertProducts", "decls.texts.title.en")],
        ),
        case(
            "store upsert products texts description pl",
            storeapi::MAX_LOCAL_DESCRIPTION_BYTES,
            "texts.description.pl",
            &[("store.upsertProducts", "decls.texts.description.pl")],
        ),
        case(
            "store upsert products texts description en",
            storeapi::MAX_LOCAL_DESCRIPTION_BYTES,
            "texts.description.en",
            &[("store.upsertProducts", "decls.texts.description.en")],
        ),
    ]
}
