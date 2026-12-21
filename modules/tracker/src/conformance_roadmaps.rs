//! Conformance probes for the tracker roadmap ops (split from `conformance.rs`).
//!
//! Each probe drives one op of a fresh `Projects` whose every capability is unreachable, with one field set to
//! `len` bytes and every other field passing its guard, and reports whether the op answered Invalid: at the cap
//! it passes its guard and answers NotFound for the project, over it Invalid.

use trackerapi::User as _;

use super::{filler, invalid, A_USER, NO_PROJECT};

/// `User::create_roadmap` in `NO_PROJECT` with the `name`, `description`, `on_behalf_of` and `model` given.
fn create_roadmap_rejected(name: String, description: String, on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.create_roadmap(id, NO_PROJECT.into(), name, description, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_ROADMAP_NAME_BYTES`, through `User::create_roadmap`.
#[doc(hidden)]
pub fn conformance_create_roadmap_name_rejected(len: usize) -> bool {
    create_roadmap_rejected(filler(len), String::new(), String::new(), String::new())
}

/// `trackerapi::MAX_ROADMAP_DESCRIPTION_BYTES`, through `User::create_roadmap`.
#[doc(hidden)]
pub fn conformance_create_roadmap_description_rejected(len: usize) -> bool {
    create_roadmap_rejected("name".into(), filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::create_roadmap`.
#[doc(hidden)]
pub fn conformance_create_roadmap_on_behalf_of_rejected(len: usize) -> bool {
    create_roadmap_rejected("name".into(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::create_roadmap`.
#[doc(hidden)]
pub fn conformance_create_roadmap_model_rejected(len: usize) -> bool {
    create_roadmap_rejected("name".into(), String::new(), String::new(), filler(len))
}

/// `User::edit_roadmap` of an unknown roadmap in `NO_PROJECT` with the `name`, `description`,
/// `on_behalf_of` and `model` given.
fn edit_roadmap_rejected(name: String, description: String, on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.edit_roadmap(
            id,
            NO_PROJECT.into(),
            A_USER.into(),
            1,
            name,
            description,
            Vec::new(),
            on_behalf_of,
            model,
        )
        .await
    })
}

/// `trackerapi::MAX_ROADMAP_NAME_BYTES`, through `User::edit_roadmap`.
#[doc(hidden)]
pub fn conformance_edit_roadmap_name_rejected(len: usize) -> bool {
    edit_roadmap_rejected(filler(len), String::new(), String::new(), String::new())
}

/// `trackerapi::MAX_ROADMAP_DESCRIPTION_BYTES`, through `User::edit_roadmap`.
#[doc(hidden)]
pub fn conformance_edit_roadmap_description_rejected(len: usize) -> bool {
    edit_roadmap_rejected(String::new(), filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::edit_roadmap`.
#[doc(hidden)]
pub fn conformance_edit_roadmap_on_behalf_of_rejected(len: usize) -> bool {
    edit_roadmap_rejected(String::new(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::edit_roadmap`.
#[doc(hidden)]
pub fn conformance_edit_roadmap_model_rejected(len: usize) -> bool {
    edit_roadmap_rejected(String::new(), String::new(), String::new(), filler(len))
}

/// `User::set_roadmap_state` of an unknown roadmap in `NO_PROJECT` with the `on_behalf_of` and `model` given.
fn set_roadmap_state_rejected(on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.set_roadmap_state(
            id,
            NO_PROJECT.into(),
            A_USER.into(),
            1,
            trackerapi::ROADMAP_STATES[0].into(),
            on_behalf_of,
            model,
        )
        .await
    })
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::set_roadmap_state`.
#[doc(hidden)]
pub fn conformance_set_roadmap_state_on_behalf_of_rejected(len: usize) -> bool {
    set_roadmap_state_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::set_roadmap_state`.
#[doc(hidden)]
pub fn conformance_set_roadmap_state_model_rejected(len: usize) -> bool {
    set_roadmap_state_rejected(String::new(), filler(len))
}

/// `User::delete_roadmap` of an unknown roadmap in `NO_PROJECT` with the `on_behalf_of` and `model` given.
fn delete_roadmap_rejected(on_behalf_of: String, model: String) -> bool {
    invalid(|svc, id| async move {
        svc.delete_roadmap(id, NO_PROJECT.into(), A_USER.into(), 1, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::delete_roadmap`.
#[doc(hidden)]
pub fn conformance_delete_roadmap_on_behalf_of_rejected(len: usize) -> bool {
    delete_roadmap_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::delete_roadmap`.
#[doc(hidden)]
pub fn conformance_delete_roadmap_model_rejected(len: usize) -> bool {
    delete_roadmap_rejected(String::new(), filler(len))
}
