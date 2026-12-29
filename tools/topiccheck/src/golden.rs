//! `contract-golden` — the VALUE-level contract baseline (remediation round 3, Step 6c).
//!
//! `cargo-public-api` diffs contract-crate SIGNATURES, but it structurally cannot see
//! the runtime VALUES built in function bodies / static initializers: the topic string,
//! version, and history policy inside each `bus::define(...)`, and the HTTP
//! verb/path/auth/success-status/retry-mode inside each generated `Operation`. A silent
//! edit to any of those ships a breaking wire change with a clean public-api diff.
//!
//! This module renders those values into stable sorted lines, diffs them against the
//! COMMITTED golden at `docs/reference/contract-golden/contracts.txt`, and fails on any
//! difference (removed = BREAKING, added = ADDITIVE — same semantics as the public-api
//! baseline). Re-bless intentional changes via
//! `cargo run -p verifyctl -- --bless-contract-golden`.
//!
//! ## Sources
//! - **Events:** [`crate::defined_topics`] — the canonical `bus::define` list, already
//!   compile-time-coupled to every events crate.
//! - **RPC (http-bound):** each generated `<snake>_rpc::route_bindings()` — impl-free
//!   and carrying the IDENTICAL `opsapi::Operation` values that `operations()` (and
//!   therefore the gateway route table) uses, so no provider impl and no DB are needed.
//!   Wire-only traits (no `#[http]`) yield zero bindings; they stay listed so a newly
//!   HTTP-bound method on them lands in the golden automatically.
//! - **RPC (wire retry semantics):** each generated `<snake>_rpc::wire_ops()` — the
//!   `opsapi::WireOp` (method + `RetryMode`) for EVERY method, http-bound AND
//!   wire-only. This closes the former blind spot (Step 6c): a wire-only method's
//!   `#[retry_safe]` was compiled only into the client and surfaced no data value, so
//!   a silent flip was guarded by review alone; it is now a golden line.
//!
//! ## Self-check (house rule: hand-maintained lists must self-verify)
//! [`rpc_modules`] is a hand-list of generated rpc modules. Before diffing, it is
//! checked against the real source of truth — every `#[rpc]` trait found under
//! `api/*/api/src/lib.rs` — and the run dies with a per-entry fix if the two drift.

use std::collections::BTreeSet;
use std::path::PathBuf;

use bus::HistoryPolicy;

use crate::workspace_root;

#[path = "golden_checks.rs"]
mod checks;

use checks::{self_check_event_samples, self_check_option_none_samples, self_check_rpc_list};

/// Header written at the top of the golden file; `#`-prefixed lines are ignored when
/// comparing, so the header never participates in the diff.
const GOLDEN_HEADER: &str = "\
# contract-golden -- VALUE-level event + rpc contract baseline (Step 6c; Step 5 serde).
# Lines: `event topic=<t> version=<n> history=<policy>` from every bus::define,
# `rpc module=<crate::mod> method=<m> verb=<V> path=<p> auth=<a> success=<n> retry=<r>`
# from every generated route_bindings(),
# `wire module=<crate::mod> method=<m> retry=<r>` from every generated wire_ops()
# (EVERY method, http-bound and wire-only),
# `payload topic=<t> version=<n> <serde-key-path>:<type>` from each events crate's
# hand-written golden_samples() -- a fully-POPULATED sample (Some/non-empty everywhere)
# plus, per CONVENTION (Step 5b), one extra sample per Option field with that field
# None (so the :null shape is pinned AND the None literal compile-couples the
# optionality: demoting Option<T> to T stops compiling) -- and
# `rpc-body module=<crate::mod> method=<m> <serde-key-path>:<type>` from each generated
# body_shapes() (http-bound request bodies only; PATH-WILDCARD args are excluded --
# they travel in the route path, never the body), and
# `rpc-arg module=<crate::mod> method=<m> param=<p> wire_key=<k> source=<body|path:{wildcard}>`
# from each generated describe() -- the per-arg mapping a data-driven gateway (D2)
# reconstructs the wire request from: this is the ONLY line pinning a path-wildcard
# arg's {wildcard} string and its wire_key (route_bindings' decode is an opaque
# closure; rpc-body strips path-wildcard args), so a silent path_args rebind FAILs
# here. The `payload`/`rpc-body` lines are a SAMPLED JSON
# key/kind fingerprint -- one concrete sample per contract, flattened to key:kind, never the
# values themselves -- so a silent
# #[serde(rename)] or a reshaped field on a sampled key lands as a golden diff.
# KNOWN GAPS (by design, of sampling a finite value set):
# - Scalar collapse: every numeric width and int-vs-float renders as `:number`; a
#   u32->i64 or int->float change is invisible.
# - String VALUES are unpinned: flatten_shape keeps only key:kind, so an enumerated field
#   (the friends/groups REASON_* sets) can have a value renamed or dropped with no diff.
# - Arrays traverse the FIRST element only; shapes beyond it are unpinned.
# - Enum/variant shapes beyond the sampled variant are unpinned (only the variant the
#   sample constructs is fingerprinted).
# - Event Option fields: BOTH cases are now pinned (populated sample -> Some-shape,
#   None sample -> :null line); the residual gap is only a skip_serializing_if change
#   would show as a REMOVED :null line, which the gate does catch as BREAKING. A field
#   that already has skip_serializing_if has no :null line: its None case is a sample
#   without the key, required by the self-check but not pinned as a line.
# - rpc-body values come from <Request>::default(), so an Option field samples as
#   `:null` and a Vec as `:array[]` (absent only under skip_serializing_if); the key
#   itself is still pinned, but its populated kind is not. Durable EVENT payloads avoid
#   this via hand-populated samples.
# ANY diff fails the blocking contract-golden verify stage: a removed line is BREAKING,
# an added line is ADDITIVE.
# Regenerate intentionally via cargo run -p verifyctl -- --bless-contract-golden.";

/// Repo-relative location of the committed golden (mirrors
/// `docs/reference/public-api-baseline/`).
const GOLDEN_REL: &str = "docs/reference/contract-golden/contracts.txt";

/// The generated rpc modules, each referenced DIRECTLY (so a renamed/removed trait
/// breaks this tool at compile time, the `defined_topics` idiom) and labeled with its
/// `crate::module` path. Each entry carries FOUR value sources from the SAME module —
/// `route_bindings()` (http-bound `Operation`s), `wire_ops()` (every method's
/// `RetryMode`, incl. wire-only), `body_shapes()` (http-bound request bodies), and
/// `describe().ops` (the `#[http]` op manifest, whose per-arg `wire_key`/`source`
/// path-wildcard mapping NEITHER route_bindings' opaque decode closure NOR
/// body_shapes' path-wildcard-stripped body pins — the pre-existing blind spot D2
/// routes on). One hand-list, one self-check ([`self_check_rpc_list`]), all four
/// value sources.
type RpcModule = (
    &'static str,
    Vec<opsapi::RouteBinding>,
    Vec<opsapi::WireOp>,
    Vec<(&'static str, serde_json::Value)>,
    Vec<opsapi::OpManifest>,
);

fn rpc_modules() -> Vec<RpcModule> {
    vec![
        (
            "accountsapi::agent_accounts_rpc",
            accountsapi::agent_accounts_rpc::route_bindings(),
            accountsapi::agent_accounts_rpc::wire_ops(),
            accountsapi::agent_accounts_rpc::body_shapes(),
            accountsapi::agent_accounts_rpc::describe().ops,
        ),
        (
            "accountsapi::agents_rpc",
            accountsapi::agents_rpc::route_bindings(),
            accountsapi::agents_rpc::wire_ops(),
            accountsapi::agents_rpc::body_shapes(),
            accountsapi::agents_rpc::describe().ops,
        ),
        (
            "accountsapi::auth_rpc",
            accountsapi::auth_rpc::route_bindings(),
            accountsapi::auth_rpc::wire_ops(),
            accountsapi::auth_rpc::body_shapes(),
            accountsapi::auth_rpc::describe().ops,
        ),
        (
            "accountsapi::client_directory_rpc",
            accountsapi::client_directory_rpc::route_bindings(),
            accountsapi::client_directory_rpc::wire_ops(),
            accountsapi::client_directory_rpc::body_shapes(),
            accountsapi::client_directory_rpc::describe().ops,
        ),
        (
            "accountsapi::contacts_rpc",
            accountsapi::contacts_rpc::route_bindings(),
            accountsapi::contacts_rpc::wire_ops(),
            accountsapi::contacts_rpc::body_shapes(),
            accountsapi::contacts_rpc::describe().ops,
        ),
        (
            "accountsapi::customer_profile_rpc",
            accountsapi::customer_profile_rpc::route_bindings(),
            accountsapi::customer_profile_rpc::wire_ops(),
            accountsapi::customer_profile_rpc::body_shapes(),
            accountsapi::customer_profile_rpc::describe().ops,
        ),
        (
            "accountsapi::directory_rpc",
            accountsapi::directory_rpc::route_bindings(),
            accountsapi::directory_rpc::wire_ops(),
            accountsapi::directory_rpc::body_shapes(),
            accountsapi::directory_rpc::describe().ops,
        ),
        (
            "accountsapi::profile_rpc",
            accountsapi::profile_rpc::route_bindings(),
            accountsapi::profile_rpc::wire_ops(),
            accountsapi::profile_rpc::body_shapes(),
            accountsapi::profile_rpc::describe().ops,
        ),
        (
            "accountsapi::report_tokens_rpc",
            accountsapi::report_tokens_rpc::route_bindings(),
            accountsapi::report_tokens_rpc::wire_ops(),
            accountsapi::report_tokens_rpc::body_shapes(),
            accountsapi::report_tokens_rpc::describe().ops,
        ),
        (
            "accountsapi::service_tokens_rpc",
            accountsapi::service_tokens_rpc::route_bindings(),
            accountsapi::service_tokens_rpc::wire_ops(),
            accountsapi::service_tokens_rpc::body_shapes(),
            accountsapi::service_tokens_rpc::describe().ops,
        ),
        (
            "accountsapi::token_state_rpc",
            accountsapi::token_state_rpc::route_bindings(),
            accountsapi::token_state_rpc::wire_ops(),
            accountsapi::token_state_rpc::body_shapes(),
            accountsapi::token_state_rpc::describe().ops,
        ),
        (
            "accountsapi::token_verifier_rpc",
            accountsapi::token_verifier_rpc::route_bindings(),
            accountsapi::token_verifier_rpc::wire_ops(),
            accountsapi::token_verifier_rpc::body_shapes(),
            accountsapi::token_verifier_rpc::describe().ops,
        ),
        (
            "apikeysapi::keys_rpc",
            apikeysapi::keys_rpc::route_bindings(),
            apikeysapi::keys_rpc::wire_ops(),
            apikeysapi::keys_rpc::body_shapes(),
            apikeysapi::keys_rpc::describe().ops,
        ),
        (
            "charactersapi::ownership_rpc",
            charactersapi::ownership_rpc::route_bindings(),
            charactersapi::ownership_rpc::wire_ops(),
            charactersapi::ownership_rpc::body_shapes(),
            charactersapi::ownership_rpc::describe().ops,
        ),
        (
            "charactersapi::user_rpc",
            charactersapi::user_rpc::route_bindings(),
            charactersapi::user_rpc::wire_ops(),
            charactersapi::user_rpc::body_shapes(),
            charactersapi::user_rpc::describe().ops,
        ),
        (
            "configapi::config_snapshot_rpc",
            configapi::config_snapshot_rpc::route_bindings(),
            configapi::config_snapshot_rpc::wire_ops(),
            configapi::config_snapshot_rpc::body_shapes(),
            configapi::config_snapshot_rpc::describe().ops,
        ),
        (
            "inventoryapi::holdings_rpc",
            inventoryapi::holdings_rpc::route_bindings(),
            inventoryapi::holdings_rpc::wire_ops(),
            inventoryapi::holdings_rpc::body_shapes(),
            inventoryapi::holdings_rpc::describe().ops,
        ),
        (
            "leaderboardapi::leaderboard_rpc",
            leaderboardapi::leaderboard_rpc::route_bindings(),
            leaderboardapi::leaderboard_rpc::wire_ops(),
            leaderboardapi::leaderboard_rpc::body_shapes(),
            leaderboardapi::leaderboard_rpc::describe().ops,
        ),
        (
            "matchapi::match_rpc",
            matchapi::match_rpc::route_bindings(),
            matchapi::match_rpc::wire_ops(),
            matchapi::match_rpc::body_shapes(),
            matchapi::match_rpc::describe().ops,
        ),
        (
            "ratingapi::mmr_reader_rpc",
            ratingapi::mmr_reader_rpc::route_bindings(),
            ratingapi::mmr_reader_rpc::wire_ops(),
            ratingapi::mmr_reader_rpc::body_shapes(),
            ratingapi::mmr_reader_rpc::describe().ops,
        ),
        (
            "walletapi::wallet_rpc",
            walletapi::wallet_rpc::route_bindings(),
            walletapi::wallet_rpc::wire_ops(),
            walletapi::wallet_rpc::body_shapes(),
            walletapi::wallet_rpc::describe().ops,
        ),
        (
            "walletapi::user_rpc",
            walletapi::user_rpc::route_bindings(),
            walletapi::user_rpc::wire_ops(),
            walletapi::user_rpc::body_shapes(),
            walletapi::user_rpc::describe().ops,
        ),
        (
            "notificationsapi::user_rpc",
            notificationsapi::user_rpc::route_bindings(),
            notificationsapi::user_rpc::wire_ops(),
            notificationsapi::user_rpc::body_shapes(),
            notificationsapi::user_rpc::describe().ops,
        ),
        (
            "friendsapi::user_rpc",
            friendsapi::user_rpc::route_bindings(),
            friendsapi::user_rpc::wire_ops(),
            friendsapi::user_rpc::body_shapes(),
            friendsapi::user_rpc::describe().ops,
        ),
        (
            "reviewapi::user_rpc",
            reviewapi::user_rpc::route_bindings(),
            reviewapi::user_rpc::wire_ops(),
            reviewapi::user_rpc::body_shapes(),
            reviewapi::user_rpc::describe().ops,
        ),
        (
            "trackerapi::user_rpc",
            trackerapi::user_rpc::route_bindings(),
            trackerapi::user_rpc::wire_ops(),
            trackerapi::user_rpc::body_shapes(),
            trackerapi::user_rpc::describe().ops,
        ),
        (
            "trackerapi::items_rpc",
            trackerapi::items_rpc::route_bindings(),
            trackerapi::items_rpc::wire_ops(),
            trackerapi::items_rpc::body_shapes(),
            trackerapi::items_rpc::describe().ops,
        ),
        (
            "groupsapi::user_rpc",
            groupsapi::user_rpc::route_bindings(),
            groupsapi::user_rpc::wire_ops(),
            groupsapi::user_rpc::body_shapes(),
            groupsapi::user_rpc::describe().ops,
        ),
        (
            "groupsapi::membership_rpc",
            groupsapi::membership_rpc::route_bindings(),
            groupsapi::membership_rpc::wire_ops(),
            groupsapi::membership_rpc::body_shapes(),
            groupsapi::membership_rpc::describe().ops,
        ),
        (
            "storageapi::user_rpc",
            storageapi::user_rpc::route_bindings(),
            storageapi::user_rpc::wire_ops(),
            storageapi::user_rpc::body_shapes(),
            storageapi::user_rpc::describe().ops,
        ),
        (
            "partyapi::user_rpc",
            partyapi::user_rpc::route_bindings(),
            partyapi::user_rpc::wire_ops(),
            partyapi::user_rpc::body_shapes(),
            partyapi::user_rpc::describe().ops,
        ),
        (
            "authzapi::authz_catalog_rpc",
            authzapi::authz_catalog_rpc::route_bindings(),
            authzapi::authz_catalog_rpc::wire_ops(),
            authzapi::authz_catalog_rpc::body_shapes(),
            authzapi::authz_catalog_rpc::describe().ops,
        ),
        (
            "authzapi::authz_write_rpc",
            authzapi::authz_write_rpc::route_bindings(),
            authzapi::authz_write_rpc::wire_ops(),
            authzapi::authz_write_rpc::body_shapes(),
            authzapi::authz_write_rpc::describe().ops,
        ),
        (
            "authzapi::authz_query_rpc",
            authzapi::authz_query_rpc::route_bindings(),
            authzapi::authz_query_rpc::wire_ops(),
            authzapi::authz_query_rpc::body_shapes(),
            authzapi::authz_query_rpc::describe().ops,
        ),
        (
            "lorehubapi::changes_rpc",
            lorehubapi::changes_rpc::route_bindings(),
            lorehubapi::changes_rpc::wire_ops(),
            lorehubapi::changes_rpc::body_shapes(),
            lorehubapi::changes_rpc::describe().ops,
        ),
        (
            "lorehubapi::merges_rpc",
            lorehubapi::merges_rpc::route_bindings(),
            lorehubapi::merges_rpc::wire_ops(),
            lorehubapi::merges_rpc::body_shapes(),
            lorehubapi::merges_rpc::describe().ops,
        ),
        (
            "lorehubapi::revisions_rpc",
            lorehubapi::revisions_rpc::route_bindings(),
            lorehubapi::revisions_rpc::wire_ops(),
            lorehubapi::revisions_rpc::body_shapes(),
            lorehubapi::revisions_rpc::describe().ops,
        ),
        (
            "lorehubapi::user_rpc",
            lorehubapi::user_rpc::route_bindings(),
            lorehubapi::user_rpc::wire_ops(),
            lorehubapi::user_rpc::body_shapes(),
            lorehubapi::user_rpc::describe().ops,
        ),
        (
            "storeapi::storefront_rpc",
            storeapi::storefront_rpc::route_bindings(),
            storeapi::storefront_rpc::wire_ops(),
            storeapi::storefront_rpc::body_shapes(),
            storeapi::storefront_rpc::describe().ops,
        ),
        (
            "storeapi::catalog_feed_rpc",
            storeapi::catalog_feed_rpc::route_bindings(),
            storeapi::catalog_feed_rpc::wire_ops(),
            storeapi::catalog_feed_rpc::body_shapes(),
            storeapi::catalog_feed_rpc::describe().ops,
        ),
        (
            "storeapi::price_lists_rpc",
            storeapi::price_lists_rpc::route_bindings(),
            storeapi::price_lists_rpc::wire_ops(),
            storeapi::price_lists_rpc::body_shapes(),
            storeapi::price_lists_rpc::describe().ops,
        ),
        (
            "storeapi::orders_rpc",
            storeapi::orders_rpc::route_bindings(),
            storeapi::orders_rpc::wire_ops(),
            storeapi::orders_rpc::body_shapes(),
            storeapi::orders_rpc::describe().ops,
        ),
        (
            "storeapi::fulfillment_rpc",
            storeapi::fulfillment_rpc::route_bindings(),
            storeapi::fulfillment_rpc::wire_ops(),
            storeapi::fulfillment_rpc::body_shapes(),
            storeapi::fulfillment_rpc::describe().ops,
        ),
        (
            "storeapi::partial_refunds_rpc",
            storeapi::partial_refunds_rpc::route_bindings(),
            storeapi::partial_refunds_rpc::wire_ops(),
            storeapi::partial_refunds_rpc::body_shapes(),
            storeapi::partial_refunds_rpc::describe().ops,
        ),
        (
            "storeapi::order_problems_rpc",
            storeapi::order_problems_rpc::route_bindings(),
            storeapi::order_problems_rpc::wire_ops(),
            storeapi::order_problems_rpc::body_shapes(),
            storeapi::order_problems_rpc::describe().ops,
        ),
        (
            "storeapi::recurring_orders_rpc",
            storeapi::recurring_orders_rpc::route_bindings(),
            storeapi::recurring_orders_rpc::wire_ops(),
            storeapi::recurring_orders_rpc::body_shapes(),
            storeapi::recurring_orders_rpc::describe().ops,
        ),
        (
            "shippingapi::shipments_rpc",
            shippingapi::shipments_rpc::route_bindings(),
            shippingapi::shipments_rpc::wire_ops(),
            shippingapi::shipments_rpc::body_shapes(),
            shippingapi::shipments_rpc::describe().ops,
        ),
        (
            "shippingapi::delivery_rpc",
            shippingapi::delivery_rpc::route_bindings(),
            shippingapi::delivery_rpc::wire_ops(),
            shippingapi::delivery_rpc::body_shapes(),
            shippingapi::delivery_rpc::describe().ops,
        ),
        (
            "opinionsapi::author_rpc",
            opinionsapi::author_rpc::route_bindings(),
            opinionsapi::author_rpc::wire_ops(),
            opinionsapi::author_rpc::body_shapes(),
            opinionsapi::author_rpc::describe().ops,
        ),
        (
            "opinionsapi::reviews_rpc",
            opinionsapi::reviews_rpc::route_bindings(),
            opinionsapi::reviews_rpc::wire_ops(),
            opinionsapi::reviews_rpc::body_shapes(),
            opinionsapi::reviews_rpc::describe().ops,
        ),
        (
            "wishesapi::wishlist_rpc",
            wishesapi::wishlist_rpc::route_bindings(),
            wishesapi::wishlist_rpc::wire_ops(),
            wishesapi::wishlist_rpc::body_shapes(),
            wishesapi::wishlist_rpc::describe().ops,
        ),
        (
            "wishesapi::alerts_rpc",
            wishesapi::alerts_rpc::route_bindings(),
            wishesapi::alerts_rpc::wire_ops(),
            wishesapi::alerts_rpc::body_shapes(),
            wishesapi::alerts_rpc::describe().ops,
        ),
        (
            "companiesapi::buyer_rpc",
            companiesapi::buyer_rpc::route_bindings(),
            companiesapi::buyer_rpc::wire_ops(),
            companiesapi::buyer_rpc::body_shapes(),
            companiesapi::buyer_rpc::describe().ops,
        ),
        (
            "companiesapi::company_directory_rpc",
            companiesapi::company_directory_rpc::route_bindings(),
            companiesapi::company_directory_rpc::wire_ops(),
            companiesapi::company_directory_rpc::body_shapes(),
            companiesapi::company_directory_rpc::describe().ops,
        ),
        (
            "paymentsapi::providers_rpc",
            paymentsapi::providers_rpc::route_bindings(),
            paymentsapi::providers_rpc::wire_ops(),
            paymentsapi::providers_rpc::body_shapes(),
            paymentsapi::providers_rpc::describe().ops,
        ),
        (
            "paymentsapi::methods_rpc",
            paymentsapi::methods_rpc::route_bindings(),
            paymentsapi::methods_rpc::wire_ops(),
            paymentsapi::methods_rpc::body_shapes(),
            paymentsapi::methods_rpc::describe().ops,
        ),
        (
            "paymentsapi::charges_rpc",
            paymentsapi::charges_rpc::route_bindings(),
            paymentsapi::charges_rpc::wire_ops(),
            paymentsapi::charges_rpc::body_shapes(),
            paymentsapi::charges_rpc::describe().ops,
        ),
        (
            "paymentsapi::pages_rpc",
            paymentsapi::pages_rpc::route_bindings(),
            paymentsapi::pages_rpc::wire_ops(),
            paymentsapi::pages_rpc::body_shapes(),
            paymentsapi::pages_rpc::describe().ops,
        ),
        (
            "paymentsapi::schedules_rpc",
            paymentsapi::schedules_rpc::route_bindings(),
            paymentsapi::schedules_rpc::wire_ops(),
            paymentsapi::schedules_rpc::body_shapes(),
            paymentsapi::schedules_rpc::describe().ops,
        ),
        (
            "paymentsapi::payouts_rpc",
            paymentsapi::payouts_rpc::route_bindings(),
            paymentsapi::payouts_rpc::wire_ops(),
            paymentsapi::payouts_rpc::body_shapes(),
            paymentsapi::payouts_rpc::describe().ops,
        ),
        (
            "paymentsapi::saved_methods_rpc",
            paymentsapi::saved_methods_rpc::route_bindings(),
            paymentsapi::saved_methods_rpc::wire_ops(),
            paymentsapi::saved_methods_rpc::body_shapes(),
            paymentsapi::saved_methods_rpc::describe().ops,
        ),
        (
            "subscriptionsapi::offers_rpc",
            subscriptionsapi::offers_rpc::route_bindings(),
            subscriptionsapi::offers_rpc::wire_ops(),
            subscriptionsapi::offers_rpc::body_shapes(),
            subscriptionsapi::offers_rpc::describe().ops,
        ),
        (
            "subscriptionsapi::subscribing_rpc",
            subscriptionsapi::subscribing_rpc::route_bindings(),
            subscriptionsapi::subscribing_rpc::wire_ops(),
            subscriptionsapi::subscribing_rpc::body_shapes(),
            subscriptionsapi::subscribing_rpc::describe().ops,
        ),
        (
            "subscriptionsapi::keeping_rpc",
            subscriptionsapi::keeping_rpc::route_bindings(),
            subscriptionsapi::keeping_rpc::wire_ops(),
            subscriptionsapi::keeping_rpc::body_shapes(),
            subscriptionsapi::keeping_rpc::describe().ops,
        ),
        (
            "loyaltyapi::points_rpc",
            loyaltyapi::points_rpc::route_bindings(),
            loyaltyapi::points_rpc::wire_ops(),
            loyaltyapi::points_rpc::body_shapes(),
            loyaltyapi::points_rpc::describe().ops,
        ),
        (
            "giftcardsapi::cards_rpc",
            giftcardsapi::cards_rpc::route_bindings(),
            giftcardsapi::cards_rpc::wire_ops(),
            giftcardsapi::cards_rpc::body_shapes(),
            giftcardsapi::cards_rpc::describe().ops,
        ),
        (
            "giftcardsapi::holds_rpc",
            giftcardsapi::holds_rpc::route_bindings(),
            giftcardsapi::holds_rpc::wire_ops(),
            giftcardsapi::holds_rpc::body_shapes(),
            giftcardsapi::holds_rpc::describe().ops,
        ),
        (
            "giftcardsapi::sales_rpc",
            giftcardsapi::sales_rpc::route_bindings(),
            giftcardsapi::sales_rpc::wire_ops(),
            giftcardsapi::sales_rpc::body_shapes(),
            giftcardsapi::sales_rpc::describe().ops,
        ),
        (
            "webhooksapi::user_rpc",
            webhooksapi::user_rpc::route_bindings(),
            webhooksapi::user_rpc::wire_ops(),
            webhooksapi::user_rpc::body_shapes(),
            webhooksapi::user_rpc::describe().ops,
        ),
        (
            "controlplane::control_plane_rpc",
            controlplane::control_plane_rpc::route_bindings(),
            controlplane::control_plane_rpc::wire_ops(),
            controlplane::control_plane_rpc::body_shapes(),
            controlplane::control_plane_rpc::describe().ops,
        ),
    ]
}

/// The hand-POPULATED durable-event wire samples for the payload fingerprint, one hand
/// per events crate — referenced DIRECTLY (the `defined_topics()`/`rpc_modules()` idiom)
/// so a renamed/removed `golden_samples` breaks this tool at compile time. Every
/// `(topic, version)` a crate DEFINES must appear here (enforced by `live_lines`'
/// didn't-forget check), and every sample here must map to a defined topic.
///
/// A `(topic, version)` may carry MULTIPLE samples — the emitted line set is the union.
/// CONVENTION (Step 5b): every `Option` field in an event payload appears in at least
/// one sample as `None`, alongside the fully-populated sample. That pins the `:null`
/// shape as a golden line AND compile-couples the optionality itself: a populated
/// `Some(x)` alone serializes identically to a required `T`, so demoting `Option<T>` to
/// `T` would leave the gate green over retained `null` JSON — the `None` literal makes
/// that demotion a compile error instead. Today the only Option field across all 7
/// events crates is `configevents::Changed.value` (two samples: update/Some,
/// delete/None). The convention is ENFORCED mechanically by
/// [`self_check_option_none_samples`] on the gate path.
///
/// Keyed by the `api/<dir>` name (`controlplane` for `core/controlplane/src/events.rs`)
/// so the Option-None tripwire can associate the fields its filesystem scan finds with
/// THIS crate's samples.
/// One golden sample: `(topic, version, payload)`.
type TopicSample = (&'static str, u32, serde_json::Value);
/// One events crate's samples, keyed by its `api/<dir>` name.
type CrateSamples = (&'static str, Vec<TopicSample>);

fn event_samples_by_crate() -> Vec<CrateSamples> {
    vec![
        ("accounts", accountsevents::golden_samples()),
        ("characters", charactersevents::golden_samples()),
        ("config", configevents::golden_samples()),
        ("match", matchevents::golden_samples()),
        ("scheduler", schedulerevents::golden_samples()),
        ("controlplane", controlplane::events::golden_samples()),
        ("wallet", walletevents::golden_samples()),
        ("mail", mailevents::golden_samples()),
        ("friends", friendsevents::golden_samples()),
        ("groups", groupsevents::golden_samples()),
        ("lorehub", lorehubevents::golden_samples()),
        ("review", reviewevents::golden_samples()),
        ("store", storeevents::golden_samples()),
        ("shipping", shippingevents::golden_samples()),
        ("payments", paymentsevents::golden_samples()),
        ("opinions", opinionsevents::golden_samples()),
        ("webhooks", webhooksevents::golden_samples()),
    ]
}

fn event_samples() -> Vec<TopicSample> {
    event_samples_by_crate()
        .into_iter()
        .flat_map(|(_, samples)| samples)
        .collect()
}

/// Flattens a serialized sample into stable `<prefix>.<serde-key>:<type>` leaf lines —
/// the serde WIRE shape (actual JSON keys, post-`#[serde(rename)]`), which cargo-public-api
/// (Rust field names) and the topic/version/history golden lines both miss. Recursive:
/// a non-empty object recurses per key (`{prefix}.{key}`); an empty object emits
/// `{prefix}:object{}`; a non-empty array recurses into its first element (`{prefix}[]`);
/// an empty array emits `{prefix}:array[]`; a scalar emits `{prefix}:<type>`.
fn flatten_shape(prefix: &str, v: &serde_json::Value, out: &mut BTreeSet<String>) {
    use serde_json::Value;
    match v {
        Value::Object(map) => {
            if map.is_empty() {
                out.insert(format!("{prefix}:object{{}}"));
            } else {
                for (k, val) in map {
                    flatten_shape(&format!("{prefix}.{k}"), val, out);
                }
            }
        }
        Value::Array(arr) => match arr.first() {
            Some(first) => flatten_shape(&format!("{prefix}[]"), first, out),
            None => {
                out.insert(format!("{prefix}:array[]"));
            }
        },
        Value::String(_) => {
            out.insert(format!("{prefix}:string"));
        }
        Value::Number(_) => {
            out.insert(format!("{prefix}:number"));
        }
        Value::Bool(_) => {
            out.insert(format!("{prefix}:bool"));
        }
        Value::Null => {
            out.insert(format!("{prefix}:null"));
        }
    }
}

/// Renders the LIVE contract values as the golden's sorted line set.
pub fn live_lines() -> anyhow::Result<BTreeSet<String>> {
    let mut lines = BTreeSet::new();
    for c in crate::defined_topics() {
        let history = match c.history {
            HistoryPolicy::MinRetention { days } => format!("min-retention:{days}d"),
            HistoryPolicy::KeepForever => "keep-forever".to_string(),
        };
        lines.insert(format!(
            "event topic={} version={} history={history}",
            c.topic, c.version
        ));
    }
    // Durable-event payload wire shapes (Step 5). The didn't-forget checks run first so
    // a newly-defined topic without a populated sample — or a new Option field without
    // a None sample — fails HERE with a per-entry fix, not as a silently-thin golden.
    self_check_event_samples()?;
    self_check_option_none_samples()?;
    for (topic, version, value) in event_samples() {
        let mut shape = BTreeSet::new();
        flatten_shape("payload", &value, &mut shape);
        for path in shape {
            lines.insert(format!("payload topic={topic} version={version} {path}"));
        }
    }
    let modules = rpc_modules();
    self_check_rpc_list(&modules.iter().map(|(l, _, _, _, _)| *l).collect::<Vec<_>>())?;
    for (label, bindings, wire_ops, body_shapes, manifest_ops) in modules {
        for rb in bindings {
            let op = rb.operation;
            lines.insert(format!(
                "rpc module={label} method={} verb={} path={} auth={:?} success={} retry={:?}",
                op.method, op.verb, op.path, op.auth, op.success, op.retry_mode
            ));
        }
        for w in wire_ops {
            lines.insert(format!(
                "wire module={label} method={} retry={:?}",
                w.method, w.retry_mode
            ));
        }
        // HTTP-bound request-body wire shapes (Step 5). Option/Vec fields are absent
        // (Default = None/empty) — documented known gap in GOLDEN_HEADER.
        for (method, value) in body_shapes {
            let mut shape = BTreeSet::new();
            flatten_shape("body", &value, &mut shape);
            for path in shape {
                lines.insert(format!("rpc-body module={label} method={method} {path}"));
            }
        }
        // describe() per-arg mappings (D1): the `param -> wire_key` binding and each
        // arg's SOURCE (`body`, or `path:{wildcard}` for a `path_args` arg). This is
        // the ONLY golden line pinning the path-wildcard string and the arg wire_key —
        // `rpc` pins the opaque Operation (its decode is a closure), and `rpc-body`
        // deliberately STRIPS path-wildcard args. A silent `path_args(x = "id")` ->
        // `("wrong")` edit (which leaves verb/path/body untouched) surfaces HERE, so
        // the data-driven gateway (D2) that routes on this mapping cannot regress
        // through a green golden.
        for op in manifest_ops {
            for arg in op.args {
                let source = match arg.source {
                    opsapi::ArgSource::Body => "body".to_string(),
                    opsapi::ArgSource::Path { wildcard } => format!("path:{wildcard}"),
                };
                lines.insert(format!(
                    "rpc-arg module={label} method={} param={} wire_key={} source={source}",
                    op.method, arg.param, arg.wire_key
                ));
            }
        }
    }
    Ok(lines)
}

/// The committed golden's line set (comments/blank lines stripped). `Ok(None)` when the
/// file does not exist yet (first run before any bless).
fn committed_lines() -> anyhow::Result<Option<BTreeSet<String>>> {
    let path = workspace_root().join(GOLDEN_REL);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)?;
    Ok(Some(
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(String::from)
            .collect(),
    ))
}

/// Diffs live vs committed. Returns the findings (empty = clean); a missing golden is
/// itself a finding pointing at the bless flow.
pub fn check() -> anyhow::Result<Vec<String>> {
    let live = live_lines()?;
    let Some(committed) = committed_lines()? else {
        return Ok(vec![format!(
            "MISSING golden {GOLDEN_REL} -- run `cargo run -p verifyctl -- --bless-contract-golden`"
        )]);
    };
    let mut findings = Vec::new();
    for l in committed.difference(&live) {
        findings.push(format!("REMOVED (BREAKING): {l}"));
    }
    for l in live.difference(&committed) {
        findings.push(format!("ADDED (additive): {l}"));
    }
    Ok(findings)
}

/// Writes the golden from the live values (the `--bless` flow).
pub fn bless() -> anyhow::Result<PathBuf> {
    let path = workspace_root().join(GOLDEN_REL);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lines = live_lines()?;
    let mut out = String::from(GOLDEN_HEADER);
    out.push('\n');
    for l in &lines {
        out.push('\n');
        out.push_str(l);
    }
    out.push('\n');
    std::fs::write(&path, out)?;
    Ok(path)
}

pub fn render_to(path: &std::path::Path) -> anyhow::Result<PathBuf> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lines = live_lines()?;
    let mut out = String::from(GOLDEN_HEADER);
    out.push('\n');
    for line in lines {
        out.push('\n');
        out.push_str(&line);
    }
    out.push('\n');
    std::fs::write(path, out)?;
    Ok(path.to_path_buf())
}

/// Entry point for `topiccheck contract-golden [--bless]`: bless writes the golden;
/// the default run diffs and exits non-zero on any finding.
pub fn run(bless_flag: bool) -> anyhow::Result<()> {
    if bless_flag {
        let path = bless()?;
        println!("contract-golden: blessed {}", path.display());
        return Ok(());
    }
    let findings = check()?;
    if findings.is_empty() {
        println!("contract-golden: OK -- live define()/operations() values match {GOLDEN_REL}");
        Ok(())
    } else {
        eprintln!("contract-golden: FAIL -- live contract values differ from {GOLDEN_REL}:");
        for f in &findings {
            eprintln!("  {f}");
        }
        eprintln!(
            "  (a changed value shows as one REMOVED + one ADDED line; if intentional, \
             re-bless via cargo run -p verifyctl -- --bless-contract-golden)"
        );
        std::process::exit(1);
    }
}

#[cfg(test)]
#[path = "golden_tests.rs"]
mod tests;
