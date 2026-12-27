//! The rows of `lorehubapi::Merges` in the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

const ID: &str = "lorehub's Merges op refuses this id with Invalid unless it is exactly 32 lowercase hex characters, before it asks accounts or loreserver. The case named after the op and the field drives the op itself with nothing wired, every other field valid: at the cap it answers its not_set_up refusal, over it, and one byte under it, Invalid";

const REVISION: &str = "lorehub's Merges op refuses this revision with Invalid unless it is exactly 64 lowercase hex characters, before it asks accounts or loreserver. The case named after the op and the field drives the op itself with nothing wired, every other field valid: at the cap it answers its not_set_up refusal, over it, and one byte under it, Invalid";

const PERSON: &str = "lorehub's Merges op refuses an empty user id and one over lorehubapi::MAX_USER_ID_BYTES with Invalid, then takes only the id accounts names as the token's user; it is bound to no statement. The case named after the op and the field drives the op itself with nothing wired";

const TOKEN: &str = "lorehub's Merges op refuses an empty token and one over lorehubapi::MAX_REPOSITORY_TOKEN_BYTES (pinned at compile time to accountsapi::MAX_ACCESS_TOKEN_BYTES) with Invalid before accounts verifies it; it is never stored, logged or echoed. The case named after the op and the field drives the op itself with nothing wired";

const MESSAGE: &str = "lorehub's Merges op refuses an empty message and one over lorehubapi::MAX_MERGE_MESSAGE_BYTES with Invalid before accounts or loreserver is asked; it goes into the merge revision's metadata only. The case named after the op and the field drives the op itself with nothing wired";

struct Field {
    name: &'static str,
    /// The op and the field's wire name.
    proves: &'static [(&'static str, &'static str)],
    /// The name the probe knows the field by.
    field: &'static str,
    cap: usize,
    exact: bool,
    basis: &'static str,
}

const BUILD: [Field; 7] = [
    Field {
        name: "lorehub build merge repository",
        proves: &[("lorehub.buildMerge", "merge.repository")],
        field: "repository",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build merge person",
        proves: &[("lorehub.buildMerge", "merge.person")],
        field: "person",
        cap: lorehub::conformance::MAX_USER_ID_BYTES,
        exact: false,
        basis: PERSON,
    },
    Field {
        name: "lorehub build merge token",
        proves: &[("lorehub.buildMerge", "merge.token")],
        field: "token",
        cap: lorehub::conformance::MAX_REPOSITORY_TOKEN_BYTES,
        exact: false,
        basis: TOKEN,
    },
    Field {
        name: "lorehub build merge source branch",
        proves: &[("lorehub.buildMerge", "merge.source_branch")],
        field: "source_branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build merge source head",
        proves: &[("lorehub.buildMerge", "merge.source_head")],
        field: "source_head",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub build merge target branch",
        proves: &[("lorehub.buildMerge", "merge.target_branch")],
        field: "target_branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build merge message",
        proves: &[("lorehub.buildMerge", "merge.message")],
        field: "message",
        cap: lorehub::conformance::MAX_MERGE_MESSAGE_BYTES,
        exact: false,
        basis: MESSAGE,
    },
];

const PUSH: [Field; 8] = [
    Field {
        name: "lorehub push merge repository",
        proves: &[("lorehub.pushMerge", "push.repository")],
        field: "repository",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub push merge person",
        proves: &[("lorehub.pushMerge", "push.person")],
        field: "person",
        cap: lorehub::conformance::MAX_USER_ID_BYTES,
        exact: false,
        basis: PERSON,
    },
    Field {
        name: "lorehub push merge token",
        proves: &[("lorehub.pushMerge", "push.token")],
        field: "token",
        cap: lorehub::conformance::MAX_REPOSITORY_TOKEN_BYTES,
        exact: false,
        basis: TOKEN,
    },
    Field {
        name: "lorehub push merge source branch",
        proves: &[("lorehub.pushMerge", "push.source_branch")],
        field: "source_branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub push merge target branch",
        proves: &[("lorehub.pushMerge", "push.target_branch")],
        field: "target_branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub push merge revision",
        proves: &[("lorehub.pushMerge", "push.revision")],
        field: "revision",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub push merge target head",
        proves: &[("lorehub.pushMerge", "push.target_head")],
        field: "target_head",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub push merge squash of",
        proves: &[("lorehub.pushMerge", "push.squash_of")],
        field: "squash_of",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
];

const BUILD_UPDATE: [Field; 7] = [
    Field {
        name: "lorehub build update repository",
        proves: &[("lorehub.buildUpdate", "update.repository")],
        field: "repository",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build update person",
        proves: &[("lorehub.buildUpdate", "update.person")],
        field: "person",
        cap: lorehub::conformance::MAX_USER_ID_BYTES,
        exact: false,
        basis: PERSON,
    },
    Field {
        name: "lorehub build update token",
        proves: &[("lorehub.buildUpdate", "update.token")],
        field: "token",
        cap: lorehub::conformance::MAX_REPOSITORY_TOKEN_BYTES,
        exact: false,
        basis: TOKEN,
    },
    Field {
        name: "lorehub build update branch",
        proves: &[("lorehub.buildUpdate", "update.branch")],
        field: "branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build update head",
        proves: &[("lorehub.buildUpdate", "update.head")],
        field: "head",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub build update from branch",
        proves: &[("lorehub.buildUpdate", "update.from_branch")],
        field: "from_branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build update message",
        proves: &[("lorehub.buildUpdate", "update.message")],
        field: "message",
        cap: lorehub::conformance::MAX_MERGE_MESSAGE_BYTES,
        exact: false,
        basis: MESSAGE,
    },
];

const PUSH_UPDATE: [Field; 6] = [
    Field {
        name: "lorehub push update repository",
        proves: &[("lorehub.pushUpdate", "push.repository")],
        field: "repository",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub push update person",
        proves: &[("lorehub.pushUpdate", "push.person")],
        field: "person",
        cap: lorehub::conformance::MAX_USER_ID_BYTES,
        exact: false,
        basis: PERSON,
    },
    Field {
        name: "lorehub push update token",
        proves: &[("lorehub.pushUpdate", "push.token")],
        field: "token",
        cap: lorehub::conformance::MAX_REPOSITORY_TOKEN_BYTES,
        exact: false,
        basis: TOKEN,
    },
    Field {
        name: "lorehub push update branch",
        proves: &[("lorehub.pushUpdate", "push.branch")],
        field: "branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub push update head",
        proves: &[("lorehub.pushUpdate", "push.head")],
        field: "head",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub push update revision",
        proves: &[("lorehub.pushUpdate", "push.revision")],
        field: "revision",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
];

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |field: &Field| {
        let (method, name) = field.proves[0];
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: name.to_owned(),
            exposure: Exposure::Wire,
        };
        let policy = InputPolicy::Validated {
            cap: field.cap,
            basis: field.basis,
        };
        (key, policy)
    };
    let fields = BUILD.iter().chain(&PUSH).chain(&BUILD_UPDATE).chain(&PUSH_UPDATE);
    fields.map(row).collect()
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    let case = |field: Field, rejected: fn(&str, usize) -> bool| CapCase {
        name: field.name,
        cap: field.cap,
        exact: field.exact,
        writer: None,
        credential: None,
        proves: field.proves,
        probe: Arc::new(move |len| rejected(field.field, len)),
    };
    let build = BUILD.map(|field| case(field, lorehub::conformance::conformance_build_merge_rejected));
    let push = PUSH.map(|field| case(field, lorehub::conformance::conformance_push_merge_rejected));
    let build_update = BUILD_UPDATE.map(|field| case(field, lorehub::conformance::conformance_build_update_rejected));
    let push_update = PUSH_UPDATE.map(|field| case(field, lorehub::conformance::conformance_push_update_rejected));
    let merge = build.into_iter().chain(push);
    merge.chain(build_update).chain(push_update).collect()
}
