//! Store media rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    vec![(
        InputKey {
            wire_method: "store.uploadMedia".to_owned(),
            wire_field_name: "data".to_owned(),
            exposure: Exposure::Wire,
        },
        InputPolicy::Validated {
            cap: storeapi::MAX_MEDIA_BASE64_BYTES,
            basis: "store::Service::upload_media checks the base64 length as its first statement, before it decodes. The \"store upload media data\" CapCase drives upload_media ITSELF with the largest GLB against a pool that cannot connect, so at the cap it answers Internal and over it Invalid; the decoded size cap would refuse that file too, so store's test base64_that_is_only_too_long_is_refused_before_it_is_decoded pins the length check by its message",
        },
    )]
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![CapCase {
        name: "store upload media data",
        cap: storeapi::MAX_MEDIA_BASE64_BYTES,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("store.uploadMedia", "data")],
        probe: Arc::new(store::conformance::conformance_upload_media_rejected),
    }]
}
