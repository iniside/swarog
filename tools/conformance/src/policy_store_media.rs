//! Store media rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

/// The text fields of `store.replaceMedia`: the name of its cap case, the cap, the field, the basis.
const REPLACE_FIELDS: [(&str, usize, &str, &str); 5] = [
    ("store replace media source", storeapi::MAX_SOURCE_BYTES, "source", "store::catalog::check_feed_source is the first statement of Service::replace_media. The \"store replace media source\" CapCase drives Service::replace_media ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store replace media external ref", storeapi::MAX_EXTERNAL_REF_BYTES, "external_ref", "store::catalog::check_external_ref runs in Service::replace_media before its one statement. The \"store replace media external ref\" CapCase drives Service::replace_media ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store replace media sha256", storeapi::MEDIA_SHA256_BYTES, "media.sha256", "store::media_lists::check_list, which Service::replace_media runs before its one statement, admits exactly MEDIA_SHA256_BYTES lowercase hex digits. The \"store replace media sha256\" CapCase drives Service::replace_media ITSELF against a pool that cannot connect, so at that length it answers Internal and at any other Invalid"),
    ("store replace media alt pl", storeapi::MAX_MEDIA_ALT_BYTES, "media.alt.pl", "store::media_lists::check_list, which Service::replace_media runs before its one statement, checks 1..=MAX_MEDIA_ALT_BYTES bytes and refuses control characters. The \"store replace media alt pl\" CapCase drives Service::replace_media ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
    ("store replace media alt en", storeapi::MAX_MEDIA_ALT_BYTES, "media.alt.en", "store::media_lists::check_list, which Service::replace_media runs before its one statement, checks 1..=MAX_MEDIA_ALT_BYTES bytes and refuses control characters. The \"store replace media alt en\" CapCase drives Service::replace_media ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid"),
];

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let mut rows = vec![(
        InputKey {
            wire_method: "store.uploadMedia".to_owned(),
            wire_field_name: "data".to_owned(),
            exposure: Exposure::Wire,
        },
        InputPolicy::Validated {
            cap: storeapi::MAX_MEDIA_BASE64_BYTES,
            basis: "store::Service::upload_media checks the base64 length as its first statement, before it decodes. The \"store upload media data\" CapCase drives upload_media ITSELF with the largest GLB against a pool that cannot connect, so at the cap it answers Internal and over it Invalid; the decoded size cap would refuse that file too, so store's test base64_that_is_only_too_long_is_refused_before_it_is_decoded pins the length check by its message",
        },
    )];
    rows.extend(REPLACE_FIELDS.map(|(_, cap, field, basis)| {
        (
            InputKey {
                wire_method: "store.replaceMedia".to_owned(),
                wire_field_name: field.to_owned(),
                exposure: Exposure::Wire,
            },
            InputPolicy::Validated { cap, basis },
        )
    }));
    rows
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    let mut cases = vec![CapCase {
        name: "store upload media data",
        cap: storeapi::MAX_MEDIA_BASE64_BYTES,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("store.uploadMedia", "data")],
        probe: Arc::new(store::conformance::conformance_upload_media_rejected),
    }];
    let proves: [&'static [(&'static str, &'static str)]; 5] = [
        &[("store.replaceMedia", "source")],
        &[("store.replaceMedia", "external_ref")],
        &[("store.replaceMedia", "media.sha256")],
        &[("store.replaceMedia", "media.alt.pl")],
        &[("store.replaceMedia", "media.alt.en")],
    ];
    cases.extend(
        REPLACE_FIELDS
            .into_iter()
            .zip(proves)
            .map(|((name, cap, field, _), proves)| CapCase {
                name,
                cap,
                exact: field == "media.sha256",
                writer: None,
                credential: None,
                proves,
                probe: Arc::new(move |len| store::conformance::conformance_replace_media_field_rejected(field, len)),
            }),
    );
    cases
}
