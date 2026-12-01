//! The `lore.user.v1` wire types and gRPC stubs, vendored from Lore v0.14.0
//! (tag commit 317f48b918f0b4d43de104d99e80ac4a57b697df). `lore.user.v1.rs` is
//! `lore-proto/src/grpc/lore.user.v1.rs` of that commit byte for byte; refresh it by
//! copying the file again from a newer tag, never by editing it. Lore's MIT licence is
//! in `LICENSE` beside `Cargo.toml`.

pub mod lore {
    pub mod user {
        pub mod v1 {
            include!("lore.user.v1.rs");
        }
    }
}
