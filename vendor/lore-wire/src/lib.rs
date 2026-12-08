//! Lore's wire types and gRPC stubs, vendored from Lore v0.15.0 (tag commit
//! ff0e65de98db84c8d258d2739a9335c029aaf0e2). Every `*.rs` file beside this one except
//! `lib.rs` and `urc.rpc.legacy.rs` is the same-named file of `lore-proto/src/grpc/` of that commit byte for byte
//! (client and server modules both): `lore.user.v1.rs`, `lore.notification.rs`,
//! `lore.revision.v1.rs`, `lore.model.v1.rs` (which `lore.revision.v1` references),
//! `urc.lock.rs` and `urc.model.rs` (which `lore.notification` references),
//! `lore.repository.v1.rs`, `lore.thin_client.v1.rs` and `lore.storage.v1.rs` (all three reference
//! `crate::lore::model`) and `urc.rpc.rs` (references
//! `super::super::model`, so it sits in `urc` beside `model`). `urc.rpc.legacy.rs` is the
//! file `lore-server/src/legacy/generated/urc.rpc.rs` of that commit, byte for byte, under a
//! different local name because it is a different file with the same package; it names its
//! types `::lore_proto::model::*`, which the `lore_proto` alias and root `model` re-export
//! below resolve to `urc::model`. Refresh them by copying the files again from a newer
//! tag, never by editing them. Lore's MIT licence is
//! in `LICENSE` beside `Cargo.toml`.
//!
//! The module nesting mirrors Lore's own: the generated code reaches its siblings by
//! `super::super::urc::*` and `crate::lore::model::v1`, so `urc` must sit at the crate root
//! and `model` / `notification` directly under `lore`; the legacy code reaches the model by
//! `::lore_proto::model`, so the `lore_proto` alias and the root `model` re-export must stay.

// Lore's own crate name, which the legacy generated code spells out as an absolute path.
extern crate self as lore_proto;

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
    pub mod repository {
        pub mod v1 {
            include!("lore.repository.v1.rs");
        }
    }
    pub mod thin_client {
        pub mod v1 {
            include!("lore.thin_client.v1.rs");
        }
    }
    pub mod storage {
        pub mod v1 {
            include!("lore.storage.v1.rs");
        }
    }
}

pub use urc::model;

pub mod urc {
    pub mod lock {
        include!("urc.lock.rs");
    }
    pub mod model {
        include!("urc.model.rs");
    }
    pub mod rpc {
        include!("urc.rpc.rs");
    }
    pub mod rpc_legacy {
        include!("urc.rpc.legacy.rs");
    }
}
