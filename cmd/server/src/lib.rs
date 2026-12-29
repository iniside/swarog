//! Library half of `server`'s (the monolith's) composition root (Step 10): the real
//! module list, extracted so `tools/checkmodules` can build the SAME set the process
//! boots without hand-mirroring it.
//!
//! The list is the build's MODULE PROFILE: the base modules (the `# base:` line of
//! `cmd/server/Cargo.toml`) are always in it, every other entry is gated by the Cargo
//! feature named after its `Module::name()`. The default build (`profile-full`) hosts
//! every module in the order below; `tools/checkmodules` links this crate with default
//! features, so its harnesses cover the full profile. `src/feature_tests.rs` ties the
//! features to the entries and to each module's `requires()`.
//!
//! Two carve-outs, both required to keep the fortress/demos rules holding
//! textually AND transitively through `tools/checkmodules`:
//!   - **`demos/webui` and `demos/shop` are EXCLUDED here.** `main.rs` pushes them onto the returned
//!     `Vec` itself, after calling `modules()`. If this crate imported `webui` or `shop`,
//!     `checkmodules → server (this lib)` would become a second consumer of a
//!     `demos/*` crate, breaking archcheck's "demos importable ONLY by cmd/server"
//!     rule (the rule can't tell "cmd/server's OWN main" from "a tool that merely
//!     depends on cmd/server's lib" — so the lib itself must never link `webui`).
//!   - **`client_plane` (the QUIC client-plane socket handle) is accepted, not
//!     constructed.** `main.rs` owns the `Arc<Mutex<edge::ClientPlaneServer>>` and
//!     decides whether to install it via `with_client_plane`; a checker passes
//!     `None` so it never touches a real QUIC listener. Gateway hosts no durable
//!     subscription either way, so the client-plane presence is invisible to
//!     `topiccheck`/`requirecheck`'s recorded event/require graph.

use std::sync::{Arc, Mutex};

use lifecycle::{Module, ProcessWiring};

/// The monolith hosts every module of its profile locally, so `wiring`'s peer addresses and
/// passthrough origins are unused — nothing here dials a peer. What IS read is the
/// credential-admission budget (`CREDENTIAL_ADMISSION_TIMEOUT_MS`, parsed by
/// `main.rs`): the monolith fronts the same two public planes as gateway-svc, so its
/// admission deadline is configured the same way (unset → the module's 5s default).
pub fn modules(
    wiring: &ProcessWiring,
    client_plane: Option<Arc<Mutex<edge::ClientPlaneServer>>>,
    // The `/push` WebSocket bounds `main.rs` parsed from env. `None` in the
    // `checkmodules` harness — the module then applies its own defaults, and no checker
    // ever models the developer's ambient shell.
    push_limits: Option<gateway::PushLimits>,
) -> Vec<Box<dyn Module>> {
    let mut gw = gateway::Gateway::new();
    if let Some(p) = client_plane {
        gw = gw.with_client_plane(p);
    }
    if let Some(budget) = wiring.admission_budget() {
        gw = gw.with_admission_budget(budget);
    }
    if let Some(limits) = push_limits {
        gw = gw.with_push_limits(limits);
    }

    vec![
        Box::new(metrics::Metrics::new()), // core-infra: mounts GET /metrics + contributes the record layer
        #[cfg(feature = "config")]
        Box::new(config::Config::new()), // DB-backed config: schema "config", provides "config.reader"
        #[cfg(feature = "characters")]
        Box::new(characters::Characters::new()), // user characters; owns schema "characters"
        #[cfg(feature = "inventory")]
        Box::new(inventory::Inventory::new()), // owner-scoped inventories; depends on characters + config
        Box::new(accounts::Accounts::new()), // user identity: sessions + dev/epic auth; owns schema "accounts"
        Box::new(admin::Admin::new()),
        #[cfg(feature = "audit")]
        Box::new(audit::Audit::new()), // append-only event ledger; owns schema "audit", records durable events in-process
        Box::new(scheduler::Scheduler::new()), // data-driven durable event source; owns schema "scheduler", emits scheduler.fired
        #[cfg(feature = "rating")]
        Box::new(rating::Rating::new()), // in-memory MMR; provides ratingapi::MmrReader, reacts to match.finished (+15/-15)
        #[cfg(feature = "match")]
        Box::new(match_module::MatchModule::new()), // records matches (schema "match"); reads rating sync, emits match.finished durably
        #[cfg(feature = "leaderboard")]
        Box::new(leaderboard::LeaderboardModule::new()), // win tally; owns schema "leaderboard", reacts to match.finished, serves GET /leaderboard
        Box::new(apikeys::ApiKeys::new()), // API-key policy store: schema "apikeys", provides apikeysapi::Keys for the gateway's key check
        #[cfg(feature = "wallet")]
        Box::new(wallet::WalletModule::new()), // user currency balances + ledger: schema "wallet", reads config for the starter grant, emits wallet.changed
        #[cfg(feature = "notifications")]
        Box::new(notifications::NotificationsModule::new()), // per-user in-app inbox: schema "notifications", fans in wallet.changed + user.promoted, prunes on scheduler.fired
        #[cfg(feature = "mail")]
        Box::new(mail::MailModule::new()), // outbound email: schema "mail", consumes mail.send_requested durably
        #[cfg(feature = "friends")]
        Box::new(friends::Friends::new()), // social graph: schema "friends", consumes accounts' Directory capability
        #[cfg(feature = "groups")]
        Box::new(groups::Groups::new()), // user groups: schema "groups", consumes accounts' Directory capability
        #[cfg(feature = "storage")]
        Box::new(storage::Storage::new()), // user cloud-save: schema "storage", caller-authored documents under OCC
        #[cfg(feature = "party")]
        Box::new(party::Party::new()), // user parties: schema "party", lease-bound memberships, consumes accounts' Directory capability
        Box::new(authz::Authz::new()), // resource authorization: schema "authz", wire-only catalog + grant writes, consumes accounts' Directory and ClientDirectory capabilities
        #[cfg(feature = "lorehub")]
        Box::new(lorehub::Lorehub::new()), // Lore repositories: schema "lorehub", declares the lorehub resource kind with authz
        #[cfg(feature = "review")]
        Box::new(review::Review::new()), // merge requests on Lore branches: schema "review", consumes authz, lorehub and accounts capabilities
        #[cfg(feature = "tracker")]
        Box::new(tracker::Tracker::new()), // projects, members and areas: schema "tracker", declares the tracker resource kind with authz, consumes accounts' Directory
        #[cfg(feature = "store")]
        Box::new(store::StoreModule::new()), // real-world shop: schema "store", catalog, stock, orders and payment providers
        #[cfg(feature = "shipping")]
        Box::new(shipping::ShippingModule::new()), // delivery address and shipment of a store order: schema "shipping", consumes store's Orders and Fulfillment
        #[cfg(feature = "opinions")]
        Box::new(opinions::OpinionsModule::new()), // product reviews of the real-world shop: schema "opinions", consumes store's Orders
        #[cfg(feature = "wishes")]
        Box::new(wishes::WishesModule::new()), // the products a shop customer keeps on a list: schema "wishes", consumes store's Orders and Storefront and accounts' Contacts
        #[cfg(feature = "companies")]
        Box::new(companies::CompaniesModule::new()), // companies that buy in the shop and who may buy for them: schema "companies", consumes accounts' Directory and Contacts, clears old invitations on scheduler.fired
        #[cfg(feature = "payments")]
        Box::new(payments::PaymentsModule::new()), // saved payment methods and whether real money can be charged, for any product: schema "payments", consumes accounts' Contacts
        #[cfg(feature = "subscriptions")]
        Box::new(subscriptions::SubscriptionsModule::new()), // products delivered again and again: schema "subscriptions"
        #[cfg(feature = "loyalty")]
        Box::new(loyalty::LoyaltyModule::new()), // points for what a person bought in the shop: schema "loyalty"
        #[cfg(feature = "giftcards")]
        Box::new(giftcards::GiftcardsModule::new()), // gift cards, a means of payment in the shop: schema "giftcards"
        #[cfg(feature = "erp")]
        Box::new(erp::ErpModule::new()), // ERP integration: schema "erp", sends paid orders out and syncs products, stock and pickings in
        #[cfg(feature = "webhooks")]
        Box::new(webhooks::WebhooksModule::new()), // outbound webhooks: schema "webhooks", consumes authz, fans events out to subscribers' URLs
        Box::new(gw), // HTTP + client QUIC front, auth-once (real accounts sessions)
    ]
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod feature_tests;
