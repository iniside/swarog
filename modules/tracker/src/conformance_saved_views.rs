//! Conformance probes for the tracker saved view ops (split from `conformance.rs`).
//!
//! Each probe drives one op of a fresh `Projects` whose every capability is unreachable, with one field at
//! `len` and every other field passing its guard, and reports whether the op answered Invalid: at the cap
//! it passes its guard and answers NotFound for the project, over it Invalid.

use trackerapi::User as _;

use super::{filler, invalid, A_USER, NO_PROJECT};

/// `User::create_view` in `NO_PROJECT` with the `name`, `query` and `columns` given.
fn create_view_rejected(name: String, query: String, columns: Vec<String>) -> bool {
    invalid(|svc, id| async move {
        svc.create_view(id, NO_PROJECT.into(), name, query, columns, false)
            .await
    })
}

/// `trackerapi::MAX_VIEW_NAME_BYTES`, through `User::create_view`.
#[doc(hidden)]
pub fn conformance_create_view_name_rejected(len: usize) -> bool {
    create_view_rejected(filler(len), String::new(), Vec::new())
}

/// `trackerapi::MAX_QUERY_BYTES`, through `User::create_view`.
#[doc(hidden)]
pub fn conformance_create_view_query_rejected(len: usize) -> bool {
    create_view_rejected("name".into(), filler(len), Vec::new())
}

/// `trackerapi::MAX_VIEW_COLUMNS`, as that many columns, through `User::create_view`.
#[doc(hidden)]
pub fn conformance_create_view_columns_rejected(len: usize) -> bool {
    create_view_rejected("name".into(), String::new(), vec!["title".into(); len])
}

/// `User::edit_view` of an unknown view in `NO_PROJECT` with the `name`, `query` and `columns` given.
fn edit_view_rejected(name: String, query: String, columns: Vec<String>) -> bool {
    invalid(|svc, id| async move {
        svc.edit_view(id, NO_PROJECT.into(), A_USER.into(), 1, name, query, columns)
            .await
    })
}

/// `trackerapi::MAX_VIEW_NAME_BYTES`, through `User::edit_view`.
#[doc(hidden)]
pub fn conformance_edit_view_name_rejected(len: usize) -> bool {
    edit_view_rejected(filler(len), String::new(), Vec::new())
}

/// `trackerapi::MAX_QUERY_BYTES`, through `User::edit_view`.
#[doc(hidden)]
pub fn conformance_edit_view_query_rejected(len: usize) -> bool {
    edit_view_rejected("name".into(), filler(len), Vec::new())
}

/// `trackerapi::MAX_VIEW_COLUMNS`, as that many columns, through `User::edit_view`.
#[doc(hidden)]
pub fn conformance_edit_view_columns_rejected(len: usize) -> bool {
    edit_view_rejected("name".into(), String::new(), vec!["title".into(); len])
}
