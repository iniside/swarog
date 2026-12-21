//! Conformance probes for the tracker milestone, duplicate-pair and merge ops (split from `conformance.rs`).
//!
//! Each probe drives one op of a fresh `Projects` whose every capability is unreachable, with one field set to
//! `len` bytes and every other field passing its guard, and reports whether the op answered Invalid: at the cap
//! it passes its guard and answers NotFound for the project or item, over it Invalid.

use trackerapi::{Items as _, User as _};

use super::{filler, invalid, A_USER, NO_ITEM, NO_PROJECT};

/// `User::create_milestone` in `NO_PROJECT` with the `title`, `description`, `on_behalf_of` and `model` given.
fn create_milestone_rejected(title: String, description: String, on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.create_milestone(
            id,
            NO_PROJECT.into(),
            title,
            description,
            String::new(),
            None,
            on_behalf_of,
            model,
        )
        .await
    })
}

/// `trackerapi::MAX_MILESTONE_TITLE_BYTES`, through `User::create_milestone`.
#[doc(hidden)]
pub fn conformance_create_milestone_title_rejected(len: usize) -> bool {
    create_milestone_rejected(filler(len), String::new(), String::new(), String::new())
}

/// `trackerapi::MAX_MILESTONE_DESCRIPTION_BYTES`, through `User::create_milestone`.
#[doc(hidden)]
pub fn conformance_create_milestone_description_rejected(len: usize) -> bool {
    create_milestone_rejected("title".into(), filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::create_milestone`.
#[doc(hidden)]
pub fn conformance_create_milestone_on_behalf_of_rejected(len: usize) -> bool {
    create_milestone_rejected("title".into(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::create_milestone`.
#[doc(hidden)]
pub fn conformance_create_milestone_model_rejected(len: usize) -> bool {
    create_milestone_rejected("title".into(), String::new(), String::new(), filler(len))
}

/// `User::edit_milestone` of an unknown milestone in `NO_PROJECT` with the `title`, `description`,
/// `on_behalf_of` and `model` given.
fn edit_milestone_rejected(title: String, description: String, on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.edit_milestone(
            id,
            NO_PROJECT.into(),
            A_USER.into(),
            1,
            title,
            description,
            String::new(),
            None,
            Vec::new(),
            on_behalf_of,
            model,
        )
        .await
    })
}

/// `trackerapi::MAX_MILESTONE_TITLE_BYTES`, through `User::edit_milestone`.
#[doc(hidden)]
pub fn conformance_edit_milestone_title_rejected(len: usize) -> bool {
    edit_milestone_rejected(filler(len), String::new(), String::new(), String::new())
}

/// `trackerapi::MAX_MILESTONE_DESCRIPTION_BYTES`, through `User::edit_milestone`.
#[doc(hidden)]
pub fn conformance_edit_milestone_description_rejected(len: usize) -> bool {
    edit_milestone_rejected(String::new(), filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::edit_milestone`.
#[doc(hidden)]
pub fn conformance_edit_milestone_on_behalf_of_rejected(len: usize) -> bool {
    edit_milestone_rejected(String::new(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::edit_milestone`.
#[doc(hidden)]
pub fn conformance_edit_milestone_model_rejected(len: usize) -> bool {
    edit_milestone_rejected(String::new(), String::new(), String::new(), filler(len))
}

/// `User::set_milestone_state` of an unknown milestone in `NO_PROJECT` with the `on_behalf_of` and `model` given.
fn set_milestone_state_rejected(on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.set_milestone_state(
            id,
            NO_PROJECT.into(),
            A_USER.into(),
            1,
            trackerapi::MILESTONE_STATES[0].into(),
            on_behalf_of,
            model,
        )
        .await
    })
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::set_milestone_state`.
#[doc(hidden)]
pub fn conformance_set_milestone_state_on_behalf_of_rejected(len: usize) -> bool {
    set_milestone_state_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::set_milestone_state`.
#[doc(hidden)]
pub fn conformance_set_milestone_state_model_rejected(len: usize) -> bool {
    set_milestone_state_rejected(String::new(), filler(len))
}

/// `User::delete_milestone` of an unknown milestone in `NO_PROJECT` with the `on_behalf_of` and `model` given.
fn delete_milestone_rejected(on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.delete_milestone(id, NO_PROJECT.into(), A_USER.into(), 1, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::delete_milestone`.
#[doc(hidden)]
pub fn conformance_delete_milestone_on_behalf_of_rejected(len: usize) -> bool {
    delete_milestone_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::delete_milestone`.
#[doc(hidden)]
pub fn conformance_delete_milestone_model_rejected(len: usize) -> bool {
    delete_milestone_rejected(String::new(), filler(len))
}

/// `Items::set_item_milestone` on `NO_ITEM` with the `on_behalf_of` and `model` given.
fn set_item_milestone_rejected(on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.set_item_milestone(id, NO_ITEM.into(), 1, A_USER.into(), on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::set_item_milestone`.
#[doc(hidden)]
pub fn conformance_set_item_milestone_on_behalf_of_rejected(len: usize) -> bool {
    set_item_milestone_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::set_item_milestone`.
#[doc(hidden)]
pub fn conformance_set_item_milestone_model_rejected(len: usize) -> bool {
    set_item_milestone_rejected(String::new(), filler(len))
}

/// `Items::resolve_pair` of an unknown pair in `NO_PROJECT` with the `on_behalf_of` and `model` given.
fn resolve_pair_rejected(on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.resolve_pair(
            id,
            NO_PROJECT.into(),
            A_USER.into(),
            trackerapi::RESOLVE_ACTIONS[0].into(),
            on_behalf_of,
            model,
        )
        .await
    })
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::resolve_pair`.
#[doc(hidden)]
pub fn conformance_resolve_pair_on_behalf_of_rejected(len: usize) -> bool {
    resolve_pair_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::resolve_pair`.
#[doc(hidden)]
pub fn conformance_resolve_pair_model_rejected(len: usize) -> bool {
    resolve_pair_rejected(String::new(), filler(len))
}

/// `Items::merge_items` of two unknown items with the `on_behalf_of` and `model` given.
fn merge_items_rejected(on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.merge_items(id, NO_ITEM.into(), format!("{NO_ITEM}-2"), 1, 1, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::merge_items`.
#[doc(hidden)]
pub fn conformance_merge_items_on_behalf_of_rejected(len: usize) -> bool {
    merge_items_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::merge_items`.
#[doc(hidden)]
pub fn conformance_merge_items_model_rejected(len: usize) -> bool {
    merge_items_rejected(String::new(), filler(len))
}
