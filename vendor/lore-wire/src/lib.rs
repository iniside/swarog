//! Lore's wire types and gRPC stubs, vendored from Lore v0.14.0 (tag commit
//! 317f48b918f0b4d43de104d99e80ac4a57b697df). Every `*.rs` file beside this one except
//! `lib.rs` is the same-named file of `lore-proto/src/grpc/` of that commit byte for byte
//! (client and server modules both): `lore.user.v1.rs`, `lore.notification.rs`,
//! `lore.revision.v1.rs`, `lore.model.v1.rs` (which `lore.revision.v1` references),
//! `urc.lock.rs` and `urc.model.rs` (which `lore.notification` references). Refresh them by
//! copying the files again from a newer tag, never by editing them. Lore's MIT licence is
//! in `LICENSE` beside `Cargo.toml`.
//!
//! The module nesting mirrors Lore's own: the generated code reaches its siblings by
//! `super::super::urc::*` and `crate::lore::model::v1`, so `urc` must sit at the crate root
//! and `model` / `notification` directly under `lore`.

pub mod lore {
    pub mod user {
        pub mod v1 {
            include!("lore.user.v1.rs");
        }
    }
    pub mod model {
        pub mod v1 {
            include!("lore.model.v1.rs");
        }
    }
    pub mod revision {
        pub mod v1 {
            include!("lore.revision.v1.rs");
        }
    }
    pub mod notification {
        include!("lore.notification.rs");
    }
}

pub mod urc {
    pub mod lock {
        include!("urc.lock.rs");
    }
    pub mod model {
        include!("urc.model.rs");
    }
}
