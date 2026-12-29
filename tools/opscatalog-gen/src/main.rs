//! `opscatalog-gen` — regenerates `opscatalog/src/generated.rs` (the `pub const
//! OPERATIONS: &[OpInfo]` table) from every `api/*/api` crate's generated
//! `<snake>_rpc::route_bindings()`.
//!
//! ## Authority
//! `route_bindings()` returns ONLY the `#[http]`-bound operations of a `#[rpc]` trait
//! (wire-only methods yield an empty vec), carrying the IDENTICAL impl-free
//! `opsapi::Operation` the gateway route table uses. Collecting them across every rpc
//! module and rendering `(method, verb, path, auth, success)` is thus a faithful, drift-free
//! projection of the served op surface — no hand-maintained method list.
//!
//! ## Didn't-forget self-check (house rule)
//! [`rpc_modules`] is the one hand-list this tool carries: the generated rpc modules it
//! calls `route_bindings()` on. Before emitting, it is diffed against the real source of
//! truth — every `#[rpc]` trait under `api/*/api/src/lib.rs` — and the run DIES with a
//! per-entry fix on any drift, so a newly-added provider can't silently be omitted from
//! the catalog (which the freshness gate could not catch, since it and the commit run the
//! SAME generator).
//!
//! ## Output & freshness
//! Deterministic: operations sorted by `method`, no timestamps. Default target is the
//! committed `opscatalog/src/generated.rs` (the re-bless: `cargo run -p opscatalog-gen`);
//! `--out <path>` writes elsewhere (the `codegen-freshness` stage regenerates to a temp
//! and diffs against the commit).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context as _, Result};

fn main() -> Result<()> {
    let out = parse_out_arg()?.unwrap_or_else(|| workspace_root().join("opscatalog/src/generated.rs"));
    let rendered = render()?;
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::write(&out, &rendered).with_context(|| format!("write {}", out.display()))?;
    println!("opscatalog-gen: wrote {}", out.display());
    Ok(())
}

/// `--out <path>` (the only flag). Absent = the committed default target.
fn parse_out_arg() -> Result<Option<PathBuf>> {
    let mut args = std::env::args().skip(1);
    let mut out = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(args.next().context("--out needs a path")?)),
            other => bail!("unknown argument {other:?} (only --out <path> is accepted)"),
        }
    }
    Ok(out)
}

/// The workspace root, from this crate's compile-time manifest dir (`tools/opscatalog-gen`
/// → up two). The tool is always run in-repo (like topiccheck / csharp-client-gen).
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// Every generated rpc module, referenced DIRECTLY (so a renamed/removed trait breaks this
/// tool at compile time) with its `crate::module` label for the filesystem self-check.
/// The hand-list mirrors topiccheck's `rpc_modules()`; wire-only modules (empty
/// `route_bindings()`) are LISTED so a newly `#[http]`-bound method lands automatically and
/// the self-check's completeness holds. Each module's `describe()` manifest carries the
/// per-arg path mapping `route_bindings()` does not.
fn rpc_modules() -> Vec<(&'static str, Vec<opsapi::RouteBinding>, opsapi::DescribeManifest)> {
    vec![
        (
            "accountsapi::agent_accounts_rpc",
            accountsapi::agent_accounts_rpc::route_bindings(),
            accountsapi::agent_accounts_rpc::describe(),
        ),
        (
            "accountsapi::agents_rpc",
            accountsapi::agents_rpc::route_bindings(),
            accountsapi::agents_rpc::describe(),
        ),
        (
            "accountsapi::auth_rpc",
            accountsapi::auth_rpc::route_bindings(),
            accountsapi::auth_rpc::describe(),
        ),
        (
            "accountsapi::client_directory_rpc",
            accountsapi::client_directory_rpc::route_bindings(),
            accountsapi::client_directory_rpc::describe(),
        ),
        (
            "accountsapi::contacts_rpc",
            accountsapi::contacts_rpc::route_bindings(),
            accountsapi::contacts_rpc::describe(),
        ),
        (
            "accountsapi::customer_profile_rpc",
            accountsapi::customer_profile_rpc::route_bindings(),
            accountsapi::customer_profile_rpc::describe(),
        ),
        (
            "accountsapi::directory_rpc",
            accountsapi::directory_rpc::route_bindings(),
            accountsapi::directory_rpc::describe(),
        ),
        (
            "accountsapi::profile_rpc",
            accountsapi::profile_rpc::route_bindings(),
            accountsapi::profile_rpc::describe(),
        ),
        (
            "accountsapi::report_tokens_rpc",
            accountsapi::report_tokens_rpc::route_bindings(),
            accountsapi::report_tokens_rpc::describe(),
        ),
        (
            "accountsapi::service_tokens_rpc",
            accountsapi::service_tokens_rpc::route_bindings(),
            accountsapi::service_tokens_rpc::describe(),
        ),
        (
            "accountsapi::token_state_rpc",
            accountsapi::token_state_rpc::route_bindings(),
            accountsapi::token_state_rpc::describe(),
        ),
        (
            "accountsapi::token_verifier_rpc",
            accountsapi::token_verifier_rpc::route_bindings(),
            accountsapi::token_verifier_rpc::describe(),
        ),
        (
            "apikeysapi::keys_rpc",
            apikeysapi::keys_rpc::route_bindings(),
            apikeysapi::keys_rpc::describe(),
        ),
        (
            "authzapi::authz_catalog_rpc",
            authzapi::authz_catalog_rpc::route_bindings(),
            authzapi::authz_catalog_rpc::describe(),
        ),
        (
            "authzapi::authz_write_rpc",
            authzapi::authz_write_rpc::route_bindings(),
            authzapi::authz_write_rpc::describe(),
        ),
        (
            "authzapi::authz_query_rpc",
            authzapi::authz_query_rpc::route_bindings(),
            authzapi::authz_query_rpc::describe(),
        ),
        (
            "charactersapi::ownership_rpc",
            charactersapi::ownership_rpc::route_bindings(),
            charactersapi::ownership_rpc::describe(),
        ),
        (
            "charactersapi::user_rpc",
            charactersapi::user_rpc::route_bindings(),
            charactersapi::user_rpc::describe(),
        ),
        (
            "companiesapi::buyer_rpc",
            companiesapi::buyer_rpc::route_bindings(),
            companiesapi::buyer_rpc::describe(),
        ),
        (
            "companiesapi::company_directory_rpc",
            companiesapi::company_directory_rpc::route_bindings(),
            companiesapi::company_directory_rpc::describe(),
        ),
        (
            "configapi::config_snapshot_rpc",
            configapi::config_snapshot_rpc::route_bindings(),
            configapi::config_snapshot_rpc::describe(),
        ),
        (
            "inventoryapi::holdings_rpc",
            inventoryapi::holdings_rpc::route_bindings(),
            inventoryapi::holdings_rpc::describe(),
        ),
        (
            "leaderboardapi::leaderboard_rpc",
            leaderboardapi::leaderboard_rpc::route_bindings(),
            leaderboardapi::leaderboard_rpc::describe(),
        ),
        (
            "lorehubapi::changes_rpc",
            lorehubapi::changes_rpc::route_bindings(),
            lorehubapi::changes_rpc::describe(),
        ),
        (
            "lorehubapi::merges_rpc",
            lorehubapi::merges_rpc::route_bindings(),
            lorehubapi::merges_rpc::describe(),
        ),
        (
            "lorehubapi::revisions_rpc",
            lorehubapi::revisions_rpc::route_bindings(),
            lorehubapi::revisions_rpc::describe(),
        ),
        (
            "lorehubapi::user_rpc",
            lorehubapi::user_rpc::route_bindings(),
            lorehubapi::user_rpc::describe(),
        ),
        (
            "matchapi::match_rpc",
            matchapi::match_rpc::route_bindings(),
            matchapi::match_rpc::describe(),
        ),
        (
            "ratingapi::mmr_reader_rpc",
            ratingapi::mmr_reader_rpc::route_bindings(),
            ratingapi::mmr_reader_rpc::describe(),
        ),
        (
            "walletapi::wallet_rpc",
            walletapi::wallet_rpc::route_bindings(),
            walletapi::wallet_rpc::describe(),
        ),
        (
            "walletapi::user_rpc",
            walletapi::user_rpc::route_bindings(),
            walletapi::user_rpc::describe(),
        ),
        (
            "notificationsapi::user_rpc",
            notificationsapi::user_rpc::route_bindings(),
            notificationsapi::user_rpc::describe(),
        ),
        (
            "friendsapi::user_rpc",
            friendsapi::user_rpc::route_bindings(),
            friendsapi::user_rpc::describe(),
        ),
        (
            "groupsapi::membership_rpc",
            groupsapi::membership_rpc::route_bindings(),
            groupsapi::membership_rpc::describe(),
        ),
        (
            "groupsapi::user_rpc",
            groupsapi::user_rpc::route_bindings(),
            groupsapi::user_rpc::describe(),
        ),
        (
            "storageapi::user_rpc",
            storageapi::user_rpc::route_bindings(),
            storageapi::user_rpc::describe(),
        ),
        (
            "partyapi::user_rpc",
            partyapi::user_rpc::route_bindings(),
            partyapi::user_rpc::describe(),
        ),
        (
            "paymentsapi::providers_rpc",
            paymentsapi::providers_rpc::route_bindings(),
            paymentsapi::providers_rpc::describe(),
        ),
        (
            "paymentsapi::methods_rpc",
            paymentsapi::methods_rpc::route_bindings(),
            paymentsapi::methods_rpc::describe(),
        ),
        (
            "paymentsapi::charges_rpc",
            paymentsapi::charges_rpc::route_bindings(),
            paymentsapi::charges_rpc::describe(),
        ),
        (
            "paymentsapi::pages_rpc",
            paymentsapi::pages_rpc::route_bindings(),
            paymentsapi::pages_rpc::describe(),
        ),
        (
            "paymentsapi::schedules_rpc",
            paymentsapi::schedules_rpc::route_bindings(),
            paymentsapi::schedules_rpc::describe(),
        ),
        (
            "paymentsapi::payouts_rpc",
            paymentsapi::payouts_rpc::route_bindings(),
            paymentsapi::payouts_rpc::describe(),
        ),
        (
            "paymentsapi::saved_methods_rpc",
            paymentsapi::saved_methods_rpc::route_bindings(),
            paymentsapi::saved_methods_rpc::describe(),
        ),
        (
            "subscriptionsapi::offers_rpc",
            subscriptionsapi::offers_rpc::route_bindings(),
            subscriptionsapi::offers_rpc::describe(),
        ),
        (
            "subscriptionsapi::subscribing_rpc",
            subscriptionsapi::subscribing_rpc::route_bindings(),
            subscriptionsapi::subscribing_rpc::describe(),
        ),
        (
            "subscriptionsapi::keeping_rpc",
            subscriptionsapi::keeping_rpc::route_bindings(),
            subscriptionsapi::keeping_rpc::describe(),
        ),
        (
            "loyaltyapi::points_rpc",
            loyaltyapi::points_rpc::route_bindings(),
            loyaltyapi::points_rpc::describe(),
        ),
        (
            "giftcardsapi::cards_rpc",
            giftcardsapi::cards_rpc::route_bindings(),
            giftcardsapi::cards_rpc::describe(),
        ),
        (
            "giftcardsapi::holds_rpc",
            giftcardsapi::holds_rpc::route_bindings(),
            giftcardsapi::holds_rpc::describe(),
        ),
        (
            "giftcardsapi::sales_rpc",
            giftcardsapi::sales_rpc::route_bindings(),
            giftcardsapi::sales_rpc::describe(),
        ),
        (
            "reviewapi::user_rpc",
            reviewapi::user_rpc::route_bindings(),
            reviewapi::user_rpc::describe(),
        ),
        (
            "trackerapi::user_rpc",
            trackerapi::user_rpc::route_bindings(),
            trackerapi::user_rpc::describe(),
        ),
        (
            "trackerapi::items_rpc",
            trackerapi::items_rpc::route_bindings(),
            trackerapi::items_rpc::describe(),
        ),
        (
            "storeapi::storefront_rpc",
            storeapi::storefront_rpc::route_bindings(),
            storeapi::storefront_rpc::describe(),
        ),
        (
            "storeapi::catalog_feed_rpc",
            storeapi::catalog_feed_rpc::route_bindings(),
            storeapi::catalog_feed_rpc::describe(),
        ),
        (
            "storeapi::price_lists_rpc",
            storeapi::price_lists_rpc::route_bindings(),
            storeapi::price_lists_rpc::describe(),
        ),
        (
            "storeapi::orders_rpc",
            storeapi::orders_rpc::route_bindings(),
            storeapi::orders_rpc::describe(),
        ),
        (
            "storeapi::fulfillment_rpc",
            storeapi::fulfillment_rpc::route_bindings(),
            storeapi::fulfillment_rpc::describe(),
        ),
        (
            "storeapi::partial_refunds_rpc",
            storeapi::partial_refunds_rpc::route_bindings(),
            storeapi::partial_refunds_rpc::describe(),
        ),
        (
            "storeapi::order_problems_rpc",
            storeapi::order_problems_rpc::route_bindings(),
            storeapi::order_problems_rpc::describe(),
        ),
        (
            "storeapi::recurring_orders_rpc",
            storeapi::recurring_orders_rpc::route_bindings(),
            storeapi::recurring_orders_rpc::describe(),
        ),
        (
            "shippingapi::shipments_rpc",
            shippingapi::shipments_rpc::route_bindings(),
            shippingapi::shipments_rpc::describe(),
        ),
        (
            "shippingapi::delivery_rpc",
            shippingapi::delivery_rpc::route_bindings(),
            shippingapi::delivery_rpc::describe(),
        ),
        (
            "opinionsapi::author_rpc",
            opinionsapi::author_rpc::route_bindings(),
            opinionsapi::author_rpc::describe(),
        ),
        (
            "opinionsapi::reviews_rpc",
            opinionsapi::reviews_rpc::route_bindings(),
            opinionsapi::reviews_rpc::describe(),
        ),
        (
            "wishesapi::alerts_rpc",
            wishesapi::alerts_rpc::route_bindings(),
            wishesapi::alerts_rpc::describe(),
        ),
        (
            "wishesapi::wishlist_rpc",
            wishesapi::wishlist_rpc::route_bindings(),
            wishesapi::wishlist_rpc::describe(),
        ),
        (
            "webhooksapi::user_rpc",
            webhooksapi::user_rpc::route_bindings(),
            webhooksapi::user_rpc::describe(),
        ),
        (
            "controlplane::control_plane_rpc",
            controlplane::control_plane_rpc::route_bindings(),
            controlplane::control_plane_rpc::describe(),
        ),
    ]
}

/// One catalog row, in the shape `opscatalog::OpInfo` renders as.
struct Row {
    method: String,
    verb: String,
    path: String,
    auth: &'static str,
    success: u16,
    /// `(rpc param, wildcard)`, sorted by param.
    path_args: Vec<(String, String)>,
}

/// `opsapi::AuthReq` → the wire string `OpInfo::auth` carries (matches csharp-client-gen).
fn auth_str(a: opsapi::AuthReq) -> &'static str {
    match a {
        opsapi::AuthReq::None => "none",
        opsapi::AuthReq::User => "user",
    }
}

/// Collects every `#[http]`-bound operation, sorted by method (deterministic). Runs the
/// self-check FIRST so a missing provider fails loudly before any output.
fn collect_rows() -> Result<Vec<Row>> {
    let modules = rpc_modules();
    self_check_rpc_list(&modules.iter().map(|(l, _, _)| *l).collect::<Vec<_>>())?;
    let mut rows: Vec<Row> = Vec::new();
    for (label, bindings, manifest) in modules {
        for rb in bindings {
            let op = rb.operation;
            let described = manifest
                .ops
                .iter()
                .find(|described| described.method == op.method)
                .with_context(|| format!("{label}: {} has a route binding but no describe() entry", op.method))?;
            let mut path_args: Vec<(String, String)> = described
                .args
                .iter()
                .filter_map(|arg| match &arg.source {
                    opsapi::ArgSource::Path { wildcard } => Some((arg.param.clone(), wildcard.clone())),
                    opsapi::ArgSource::Body => None,
                })
                .collect();
            path_args.sort();
            rows.push(Row {
                method: op.method,
                verb: op.verb,
                path: op.path,
                auth: auth_str(op.auth),
                success: op.success,
                path_args,
            });
        }
    }
    rows.sort_by(|a, b| a.method.cmp(&b.method));
    Ok(rows)
}

/// Renders the full `generated.rs` (header + sorted array). Byte-stable for the diff.
fn render() -> Result<String> {
    Ok(render_rows(&collect_rows()?))
}

/// The file text for `rows`, already sorted.
fn render_rows(rows: &[Row]) -> String {
    let mut out = String::new();
    out.push_str(
        "// @generated by tools/opscatalog-gen -- DO NOT EDIT BY HAND.\n\
         // Regenerate: cargo run -p opscatalog-gen (freshness-gated by verifyctl codegen-freshness).\n\
         // Source: every #[http]-bound operation's route_bindings() across api/*/api, sorted by method.\n\
         pub const OPERATIONS: &[OpInfo] = &[\n",
    );
    for r in rows {
        let path_args: Vec<String> = r
            .path_args
            .iter()
            .map(|(param, wildcard)| format!("({param:?}, {wildcard:?})"))
            .collect();
        out.push_str(&format!(
            "    OpInfo {{ method: {:?}, verb: {:?}, path: {:?}, auth: {:?}, success: {}, path_args: &[{}] }},\n",
            r.method,
            r.verb,
            r.path,
            r.auth,
            r.success,
            path_args.join(", ")
        ));
    }
    out.push_str("];\n");
    out
}

// ---------------------------------------------------------------------------
// Didn't-forget self-check (ported from topiccheck's contract-golden)
// ---------------------------------------------------------------------------

/// `OwnerOf` → `owner_of` — the module-name derivation `rpc_macro::to_snake` applies.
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

/// Every `#[rpc]`-annotated trait of a SERVED domain under `<root>/api/*/api/src/`, plus
/// every one under `<root>/core/controlplane/src/`, as `"<crate>::<snake>_rpc"` labels —
/// the source of truth the [`rpc_modules`] hand-list must match. The file set comes from
/// [`rpc_contract_model::contract_sources`], so a trait moved out of `lib.rs` into a
/// sibling module is still seen.
///
/// "Served" is [`rpc_contract_model::served_domains`]: the catalog projects the ops a
/// process actually fronts, so a domain whose contracts landed ahead of its
/// `modules/<name>` contributes no rows and is not required in the hand-list until the
/// module's commit. `core/controlplane` is served by core in every edge process, so it
/// counts as served whenever it exists.
///
/// The root is a parameter (the production caller passes [`workspace_root`]) so the
/// served/unserved split is exercisable against a synthetic tree, which the real repo can
/// only show in whatever state it happens to be in.
fn rpc_modules_from_fs_at(root: &Path) -> Result<FsRpcModules> {
    let served = rpc_contract_model::served_domains(root)
        .with_context(|| format!("list served domains under {}/modules", root.display()))?;
    let api_root = root.join("api");
    let mut expected = FsRpcModules::default();
    for entry in std::fs::read_dir(&api_root)? {
        let dir = entry?.path();
        let domain = dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_owned();
        let is_served = served.contains(&domain);
        for label in rpc_trait_labels(&dir.join("api"))? {
            if is_served {
                expected.served.insert(label);
            } else {
                expected.unserved.insert(label, domain.clone());
            }
        }
    }
    expected
        .served
        .extend(rpc_trait_labels(&root.join("core").join("controlplane"))?);
    Ok(expected)
}

/// The `"<crate>::<snake>_rpc"` label of every `#[rpc]` trait in the crate at `crate_dir`;
/// empty when the directory holds no crate.
fn rpc_trait_labels(crate_dir: &Path) -> Result<Vec<String>> {
    let cargo = crate_dir.join("Cargo.toml");
    let src_dir = crate_dir.join("src");
    if !cargo.is_file() || !src_dir.is_dir() {
        return Ok(Vec::new());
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
    let mut labels = Vec::new();
    for file in rpc_contract_model::contract_sources(&src_dir)? {
        let src = std::fs::read_to_string(&file)?;
        let lines: Vec<&str> = src.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.trim_start().starts_with("#[rpc(") {
                continue;
            }
            let trait_name = lines[i + 1..].iter().find_map(|l| {
                let t = l.trim_start();
                t.strip_prefix("pub trait ")
                    .map(|r| r.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_string())
            });
            match trait_name {
                Some(t) if !t.is_empty() => {
                    labels.push(format!("{crate_name}::{}_rpc", to_snake(&t)));
                }
                _ => bail!(
                    "{}:{}: found `#[rpc(` with no following `pub trait`",
                    file.display(),
                    i + 1
                ),
            }
        }
    }
    Ok(labels)
}

/// The `#[rpc]` trait labels found under `api/*/api`, split by whether the domain is
/// SERVED (`modules/<domain>` exists). The unserved half is carried so a stale-entry
/// message can tell "the trait is gone" apart from "the trait is still there, its module
/// is not" — the two need opposite fixes.
#[derive(Default)]
struct FsRpcModules {
    served: BTreeSet<String>,
    /// label -> the `api/<domain>` dir it was found under.
    unserved: BTreeMap<String, String>,
}

/// Dies if [`rpc_modules`] drifts from the `#[rpc]` traits of SERVED domains under
/// `api/*/api` and of `core/controlplane`.
fn self_check_rpc_list(listed: &[&'static str]) -> Result<()> {
    self_check_rpc_list_at(&workspace_root(), listed)
}

/// [`self_check_rpc_list`] against an explicit workspace root.
fn self_check_rpc_list_at(root: &Path, listed: &[&'static str]) -> Result<()> {
    let expected = rpc_modules_from_fs_at(root)?;
    let listed: BTreeSet<String> = listed.iter().map(|s| s.to_string()).collect();
    let mut drift = Vec::new();
    for m in expected.served.difference(&listed) {
        drift.push(format!(
            "MISSING from rpc_modules(): {m} -- add `(\"{m}\", {m}::route_bindings(), {m}::describe())` to \
             tools/opscatalog-gen/src/main.rs"
        ));
    }
    for m in listed.difference(&expected.served) {
        drift.push(match expected.unserved.get(m) {
            Some(domain) => format!(
                "STALE in rpc_modules(): {m} -- its #[rpc] trait still exists under \
                 api/{domain}/api, but there is no modules/{domain}, so the catalog projects \
                 no ops for it; remove the entry and restore it with the module"
            ),
            None => format!(
                "STALE in rpc_modules(): {m} -- no matching #[rpc] trait under api/*/api or \
                 core/controlplane; remove it"
            ),
        });
    }
    if drift.is_empty() {
        Ok(())
    } else {
        bail!(
            "opscatalog-gen: rpc-module hand-list drifted from its #[rpc] traits:\n  {}",
            drift.join("\n  ")
        )
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
