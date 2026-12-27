//! The rows of `lorehubapi::Changes` and `lorehub.commitChange` in the input policy and cap cases, as
//! `policy_lorehub_merges.rs`.

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

const ID: &str = "lorehub refuses this id with Invalid unless it is exactly 32 lowercase hex characters, before it asks accounts or loreserver. The case named after the op and the field drives the op itself, every other field valid: at the cap it passes its checks, over it Invalid, and one byte under it too";

const REVISION: &str = "lorehub refuses this hash with Invalid unless it is exactly 64 lowercase hex characters, before it asks accounts or loreserver. The case named after the op and the field drives the op itself, every other field valid: at the cap it passes its checks, over it Invalid, and one byte under it too";

const PERSON: &str = "lorehub refuses an empty user id and one over lorehubapi::MAX_USER_ID_BYTES with Invalid, then takes only the id accounts names as the token's user; it is bound to no statement. The case named after the op and the field drives the op itself, every other field valid: at the cap it passes its checks, over it Invalid";

const TOKEN: &str = "lorehub refuses an empty token and one over lorehubapi::MAX_REPOSITORY_TOKEN_BYTES with Invalid before accounts verifies it; it is never stored, logged or echoed. The case named after the op and the field drives the op itself, every other field valid: at the cap it passes its checks, over it Invalid";

const NAME: &str = "lorehub refuses an empty branch name, one over lorehubapi::MAX_BRANCH_NAME_BYTES and one with a NUL with Invalid before accounts or loreserver is asked; it goes to loreserver only. The case named after the op and the field drives the op itself, every other field valid: at the cap it passes its checks, over it Invalid";

const MESSAGE: &str = "lorehub refuses an empty message, one with a NUL and one over the op's cap with Invalid before accounts or loreserver is asked; it goes into the revision's metadata. The case named after the op and the field drives the op itself, every other field valid: at the cap it passes its checks, over it Invalid";

const PATH: &str = "lorehub refuses more than lorehubapi::MAX_CHANGE_FILES files, an empty path and one over lorehubapi::MAX_CHANGE_PATH_BYTES with Invalid before accounts or loreserver is asked; the path is looked up in the revision, bound to no statement. The case named after the op and the field drives the op itself, every other field valid: at the cap it passes its checks, over it Invalid; the file count case drives the op with the most files and one more";

const CONTENT: &str = "The transport bounds it (the gateway's 1 MiB body, the edge's frame) and lorehub refuses what is no base64 with Invalid. Contents of one change together over lorehubapi::MAX_CHANGE_BYTES are answered as the refusal too_large before accounts, loreserver or a statement is asked, not as Invalid; lorehub's tests drive both ops at the limit and a byte over it";

const ACTION: &str =
    "a unit enum of lorehubapi (add, replace, delete): any other value fails to decode before lorehub runs";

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

const CREATE: [Field; 7] = [
    Field {
        name: "lorehub create branch repository",
        proves: &[("lorehub.createBranch", "branch.repository")],
        field: "repository",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub create branch person",
        proves: &[("lorehub.createBranch", "branch.person")],
        field: "person",
        cap: lorehub::conformance::MAX_USER_ID_BYTES,
        exact: false,
        basis: PERSON,
    },
    Field {
        name: "lorehub create branch token",
        proves: &[("lorehub.createBranch", "branch.token")],
        field: "token",
        cap: lorehub::conformance::MAX_REPOSITORY_TOKEN_BYTES,
        exact: false,
        basis: TOKEN,
    },
    Field {
        name: "lorehub create branch branch",
        proves: &[("lorehub.createBranch", "branch.branch")],
        field: "branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub create branch name",
        proves: &[("lorehub.createBranch", "branch.name")],
        field: "name",
        cap: lorehub::conformance::MAX_BRANCH_NAME_BYTES,
        exact: false,
        basis: NAME,
    },
    Field {
        name: "lorehub create branch parent",
        proves: &[("lorehub.createBranch", "branch.parent")],
        field: "parent",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub create branch start",
        proves: &[("lorehub.createBranch", "branch.start")],
        field: "start",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
];

const BUILD: [Field; 10] = [
    Field {
        name: "lorehub build change repository",
        proves: &[("lorehub.buildChange", "change.repository")],
        field: "repository",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build change person",
        proves: &[("lorehub.buildChange", "change.person")],
        field: "person",
        cap: lorehub::conformance::MAX_USER_ID_BYTES,
        exact: false,
        basis: PERSON,
    },
    Field {
        name: "lorehub build change token",
        proves: &[("lorehub.buildChange", "change.token")],
        field: "token",
        cap: lorehub::conformance::MAX_REPOSITORY_TOKEN_BYTES,
        exact: false,
        basis: TOKEN,
    },
    Field {
        name: "lorehub build change branch",
        proves: &[("lorehub.buildChange", "change.branch")],
        field: "branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build change head",
        proves: &[("lorehub.buildChange", "change.head")],
        field: "head",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub build change parent",
        proves: &[("lorehub.buildChange", "change.parent")],
        field: "parent",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub build change message",
        proves: &[("lorehub.buildChange", "change.message")],
        field: "message",
        cap: lorehub::conformance::MAX_MERGE_MESSAGE_BYTES,
        exact: false,
        basis: MESSAGE,
    },
    Field {
        name: "lorehub build change path",
        proves: &[("lorehub.buildChange", "change.files.path")],
        field: "path",
        cap: lorehub::conformance::MAX_CHANGE_PATH_BYTES,
        exact: false,
        basis: PATH,
    },
    Field {
        name: "lorehub build change hash",
        proves: &[("lorehub.buildChange", "change.files.stored.hash")],
        field: "hash",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub build change file",
        proves: &[("lorehub.buildChange", "change.files.stored.file")],
        field: "file",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
];

const PUSH: [Field; 6] = [
    Field {
        name: "lorehub push change repository",
        proves: &[("lorehub.pushChange", "push.repository")],
        field: "repository",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub push change person",
        proves: &[("lorehub.pushChange", "push.person")],
        field: "person",
        cap: lorehub::conformance::MAX_USER_ID_BYTES,
        exact: false,
        basis: PERSON,
    },
    Field {
        name: "lorehub push change token",
        proves: &[("lorehub.pushChange", "push.token")],
        field: "token",
        cap: lorehub::conformance::MAX_REPOSITORY_TOKEN_BYTES,
        exact: false,
        basis: TOKEN,
    },
    Field {
        name: "lorehub push change branch",
        proves: &[("lorehub.pushChange", "push.branch")],
        field: "branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub push change head",
        proves: &[("lorehub.pushChange", "push.head")],
        field: "head",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub push change revision",
        proves: &[("lorehub.pushChange", "push.revision")],
        field: "revision",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
];

const COMMIT: [Field; 8] = [
    Field {
        name: "lorehub commit change repository",
        proves: &[("lorehub.commitChange", "repository")],
        field: "repository",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub commit change branch",
        proves: &[("lorehub.commitChange", "branch")],
        field: "branch",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub commit change head",
        proves: &[("lorehub.commitChange", "head")],
        field: "head",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub commit change message",
        proves: &[("lorehub.commitChange", "message")],
        field: "message",
        cap: lorehub::conformance::MAX_COMMIT_MESSAGE_BYTES,
        exact: false,
        basis: MESSAGE,
    },
    Field {
        name: "lorehub commit change path",
        proves: &[("lorehub.commitChange", "files.path")],
        field: "path",
        cap: lorehub::conformance::MAX_CHANGE_PATH_BYTES,
        exact: false,
        basis: PATH,
    },
    Field {
        name: "lorehub commit change stored hash",
        proves: &[("lorehub.commitChange", "files.stored.hash")],
        field: "hash",
        cap: lorehub::conformance::REVISION_HEX_BYTES,
        exact: true,
        basis: REVISION,
    },
    Field {
        name: "lorehub commit change stored file",
        proves: &[("lorehub.commitChange", "files.stored.file")],
        field: "file",
        cap: lorehub::conformance::ID_HEX_BYTES,
        exact: true,
        basis: ID,
    },
    Field {
        name: "lorehub commit change token",
        proves: &[("lorehub.commitChange", "token")],
        field: "token",
        cap: lorehub::conformance::MAX_REPOSITORY_TOKEN_BYTES,
        exact: false,
        basis: TOKEN,
    },
];

/// The counts, which prove no field of their own.
const COUNTS: [Field; 2] = [
    Field {
        name: "lorehub build change file count",
        proves: &[],
        field: "files",
        cap: lorehub::conformance::MAX_CHANGE_FILES,
        exact: false,
        basis: PATH,
    },
    Field {
        name: "lorehub commit change file count",
        proves: &[],
        field: "files",
        cap: lorehub::conformance::MAX_CHANGE_FILES,
        exact: false,
        basis: PATH,
    },
];

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let key = |method: &str, name: &str, exposure| InputKey {
        wire_method: method.to_owned(),
        wire_field_name: name.to_owned(),
        exposure,
    };
    let row = |field: &Field, exposure| {
        let (method, name) = field.proves[0];
        let policy = InputPolicy::Validated {
            cap: field.cap,
            basis: field.basis,
        };
        (key(method, name, exposure), policy)
    };
    let wire = CREATE.iter().chain(&BUILD).chain(&PUSH);
    let mut rows: Vec<_> = wire.map(|field| row(field, Exposure::Wire)).collect();
    rows.extend(COMMIT.iter().map(|field| row(field, Exposure::External)));
    for (method, name, exposure, rationale) in [
        ("lorehub.buildChange", "change.files.action", Exposure::Wire, ACTION),
        ("lorehub.buildChange", "change.files.content", Exposure::Wire, CONTENT),
        ("lorehub.commitChange", "files.action", Exposure::External, ACTION),
        ("lorehub.commitChange", "files.content", Exposure::External, CONTENT),
    ] {
        rows.push((key(method, name, exposure), InputPolicy::Opaque { rationale }));
    }
    rows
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
    let create = CREATE.map(|field| case(field, lorehub::conformance::conformance_create_branch_rejected));
    let build = BUILD.map(|field| case(field, lorehub::conformance::conformance_build_change_rejected));
    let push = PUSH.map(|field| case(field, lorehub::conformance::conformance_push_change_rejected));
    let commit = COMMIT.map(|field| case(field, lorehub::conformance::conformance_commit_change_rejected));
    let [built, committed] = COUNTS;
    let counts = [
        case(built, lorehub::conformance::conformance_build_change_rejected),
        case(committed, lorehub::conformance::conformance_commit_change_rejected),
    ];
    let wire = create.into_iter().chain(build).chain(push);
    wire.chain(commit).chain(counts).collect()
}
