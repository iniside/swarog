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
#   would show as a REMOVED :null line, which the gate does catch as BREAKING.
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

/// Text-scan tripwire input (a comment-filtered line scan, NO lexer): every field
/// declared `pub <name>: Option<` on one line. Its tolerance: a `//`-leading line is
/// skipped (so `Option<` in a doc comment is not a phantom hit), and a multi-line
/// field declaration or a `#[serde(rename)]`d Option field (whose sample key would
/// differ from the Rust name) is out of scope — neither exists in any events crate
/// today, and introducing one lands here as a loud false-fail to resolve consciously,
/// not a silent pass.
fn scan_option_fields(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        let Some(rest) = t.strip_prefix("pub ") else { continue };
        let Some((name, ty)) = rest.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if ty.trim_start().starts_with("Option<")
            && !name.is_empty()
            && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            out.insert(name.to_string());
        }
    }
    out
}

/// The pure core of the Option-None tripwire: for one crate's scanned Option fields,
/// require that flattening the crate's samples yields a `…<field>:null` leaf for each —
/// i.e. at least one sample carries the field as `None`. Returns per-field gap messages.
fn option_none_gaps(
    source: &str,
    option_fields: &BTreeSet<String>,
    samples: &[(&'static str, u32, serde_json::Value)],
) -> Vec<String> {
    let mut leaves = BTreeSet::new();
    for (_, _, v) in samples {
        flatten_shape("payload", v, &mut leaves);
    }
    option_fields
        .iter()
        .filter(|f| {
            let needle = format!(".{f}:null");
            !leaves.iter().any(|l| l.ends_with(&needle))
        })
        .map(|f| {
            format!(
                "events source {source} field `{f}` is Option but no golden \
                 sample covers its None case -- add a None-populated sample to that \
                 crate's golden_samples()"
            )
        })
        .collect()
}

/// Gate-path enforcement of the Option-None convention (Step 5b follow-up): the
/// convention was previously prose-only, so the NEXT Option field added to any events
/// crate would silently reopen the Option→T blindness. This scans every
/// `api/*/events/src/lib.rs` and `core/controlplane/src/events.rs` for
/// `pub <name>: Option<` fields and fails the run with a per-field fix unless that
/// crate's samples pin the field's `:null` shape. A crate with Option fields that is
/// missing from [`event_samples_by_crate`] is itself a finding.
fn self_check_option_none_samples() -> anyhow::Result<()> {
    let by_crate: std::collections::BTreeMap<&str, Vec<(&'static str, u32, serde_json::Value)>> =
        event_samples_by_crate().into_iter().collect();
    let root = workspace_root();
    let api_root = root.join("api");
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(&api_root)? {
        let dir = entry?.path();
        let dir_name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("non-utf8 dir name under {}", api_root.display()))?;
        let label = format!("api/{dir_name}/events");
        sources.push((dir_name, label, dir.join("events").join("src").join("lib.rs"), false));
    }
    sources.push((
        "controlplane".to_string(),
        "core/controlplane/src/events.rs".to_string(),
        root.join("core").join("controlplane").join("src").join("events.rs"),
        true,
    ));
    let mut findings = Vec::new();
    for (key, label, path, required) in sources {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if required => {
                findings.push(format!(
                    "{label} could not be read ({e}) -- this scan hardcodes its path; \
                     update tools/topiccheck/src/golden.rs if the file moved"
                ));
                continue;
            }
            Err(_) => continue, // domain has no events crate -- nothing to scan
        };
        let fields = scan_option_fields(&text);
        if fields.is_empty() {
            continue;
        }
        match by_crate.get(key.as_str()) {
            Some(samples) => findings.extend(option_none_gaps(&label, &fields, samples)),
            None => findings.push(format!(
                "{label} declares Option payload fields but is missing from \
                 event_samples_by_crate() -- add its golden_samples() to \
                 tools/topiccheck/src/golden.rs"
            )),
        }
    }
    if findings.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(
            "contract-golden: Option-None sample convention violated (fix before any diff \
             runs):\n  {}",
            findings.join("\n  ")
        )
    }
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

/// Didn't-forget check (house rule: hand-maintained lists self-verify): every
/// `(topic, version)` in `defined_topics()` MUST have at least one `golden_samples()`
/// entry, and every sample must map to a defined topic. A new durable event with no
/// populated sample would otherwise ship its wire shape unpinned — the exact blind gate
/// this step closes.
fn self_check_event_samples() -> anyhow::Result<()> {
    let defined: BTreeSet<(String, u32)> = crate::defined_topics()
        .into_iter()
        .map(|c| (c.topic, c.version))
        .collect();
    let sampled: BTreeSet<(String, u32)> = event_samples()
        .into_iter()
        .map(|(t, v, _)| (t.to_string(), v))
        .collect();
    let drift = event_sample_drift(&defined, &sampled);
    if drift.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(
            "contract-golden: event golden_samples() drifted from defined_topics() (fix \
             before any diff runs):\n  {}",
            drift.join("\n  ")
        )
    }
}

/// The pure set-difference core of [`self_check_event_samples`], factored out so a test
/// can execute the MISSING/STALE branches on a fixture (proving the failing branch, not
/// merely asserting its absence on the real crate).
fn event_sample_drift(defined: &BTreeSet<(String, u32)>, sampled: &BTreeSet<(String, u32)>) -> Vec<String> {
    let mut drift = Vec::new();
    for (t, v) in defined.difference(sampled) {
        drift.push(format!(
            "MISSING golden_samples() for defined topic {t} v{v} -- add a POPULATED entry \
             to the owning api/*/events/src/lib.rs golden_samples() (every field Some/non-empty)"
        ));
    }
    for (t, v) in sampled.difference(defined) {
        drift.push(format!(
            "STALE golden_samples() entry {t} v{v} -- topiccheck's defined_topics() names \
             no contract for it. If the bus::define still EXISTS, defined_topics() is the \
             stale hand-list: add of(<crate>::<CONST>.contract()) there. Remove the sample \
             ONLY when the define is genuinely gone -- deleting it beside a live define \
             greens this check and ships the topic with its wire shape unpinned"
        ));
    }
    drift
}

/// `OwnerOf` -> `owner_of` — the module-name derivation `rpc_macro::to_snake` applies,
/// duplicated here for the filesystem self-check (4 lines, stable by contract: the
/// generated module name IS part of every api crate's public surface).
fn to_snake(pascal: &str) -> String {
    let mut out = String::new();
    for (i, c) in pascal.chars().enumerate() {
        if c.is_uppercase() {
            if i != 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The source of truth for the [`rpc_modules`] hand-list: every `#[rpc]`-annotated
/// trait under `api/*/api/src/` and `core/controlplane/src/`, rendered as
/// `"<crate>::<snake>_rpc"` labels. The file set comes from
/// [`rpc_contract_model::contract_sources`], so a trait moved out of `lib.rs` into a
/// sibling module is still seen.
fn rpc_modules_from_fs() -> anyhow::Result<BTreeSet<String>> {
    let root = workspace_root();
    let api_root = root.join("api");
    let mut crates = Vec::new();
    for entry in std::fs::read_dir(&api_root)? {
        crates.push(entry?.path().join("api"));
    }
    crates.push(root.join("core").join("controlplane"));
    let mut expected = BTreeSet::new();
    for crate_dir in crates {
        let cargo = crate_dir.join("Cargo.toml");
        let src_dir = crate_dir.join("src");
        if !cargo.is_file() || !src_dir.is_dir() {
            continue;
        }
        let crate_name = std::fs::read_to_string(&cargo)?
            .lines()
            .find_map(|l| {
                l.strip_prefix("name = \"")
                    .and_then(|r| r.strip_suffix('"'))
                    .map(String::from)
            })
            .ok_or_else(|| anyhow::anyhow!("no `name = \"..\"` in {}", cargo.display()))?
            .replace('-', "_");
        for file in rpc_contract_model::contract_sources(&src_dir)? {
            let src = std::fs::read_to_string(&file)?;
            let lines: Vec<&str> = src.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if !line.trim_start().starts_with("#[rpc(") {
                    continue;
                }
                // The trait item follows the attribute (possibly after more attributes).
                let trait_name = lines[i + 1..].iter().find_map(|l| {
                    let t = l.trim_start();
                    t.strip_prefix("pub trait ")
                        .map(|r| r.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_string())
                });
                match trait_name {
                    Some(t) if !t.is_empty() => {
                        expected.insert(format!("{crate_name}::{}_rpc", to_snake(&t)));
                    }
                    _ => anyhow::bail!(
                        "{}:{}: found `#[rpc(` with no following `pub trait`",
                        file.display(),
                        i + 1
                    ),
                }
            }
        }
    }
    Ok(expected)
}

/// Dies (per house rule) if the [`rpc_modules`] hand-list drifts from the `#[rpc]`
/// traits actually present under `api/*/api/` and `core/controlplane/`, with a per-entry
/// fix.
fn self_check_rpc_list(listed: &[&'static str]) -> anyhow::Result<()> {
    let expected = rpc_modules_from_fs()?;
    let listed: BTreeSet<String> = listed.iter().map(|s| s.to_string()).collect();
    let mut drift = Vec::new();
    for m in expected.difference(&listed) {
        drift.push(format!(
            "MISSING from rpc_modules(): {m} -- add `(\"{m}\", {m}::route_bindings())` \
             to tools/topiccheck/src/golden.rs"
        ));
    }
    for m in listed.difference(&expected) {
        drift.push(format!(
            "STALE in rpc_modules(): {m} -- no matching #[rpc] trait under api/*/api or \
             core/controlplane; remove it from tools/topiccheck/src/golden.rs"
        ));
    }
    if drift.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(
            "contract-golden: rpc-module hand-list drifted from its #[rpc] traits (fix before \
             any diff runs):\n  {}",
            drift.join("\n  ")
        )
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
