// ============================================================================
// Owner — the polymorphic owner. Referenced by id, no cross-module FK.
// ============================================================================

/// Who an inventory belongs to. `otype` is `"user"` or `"character"`; `id` is the
/// user/character uuid. The polymorphism lives entirely inside this module.
pub(crate) struct Owner {
    pub(crate) otype: String,
    pub(crate) id: String,
}

impl Owner {
    pub(crate) fn user(id: impl Into<String>) -> Owner {
        Owner {
            otype: "user".into(),
            id: id.into(),
        }
    }
    pub(crate) fn character(id: impl Into<String>) -> Owner {
        Owner {
            otype: "character".into(),
            id: id.into(),
        }
    }
}
