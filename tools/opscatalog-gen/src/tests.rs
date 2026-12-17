use super::{
    collect_rows, render, render_rows, rpc_modules, rpc_modules_from_fs_at, self_check_rpc_list,
    self_check_rpc_list_at, workspace_root, Row,
};
use std::path::{Path, PathBuf};

/// The committed `opscatalog/src/generated.rs` is what `main` would write now: the same
/// `render()` over the same linked contract crates, compared byte for byte as verifyctl's
/// `codegen-freshness` stage does. Without this a per-step `cargo test` never sees a stale
/// catalog, and every test reading `opscatalog::OPERATIONS` checks against the old op set.
#[test]
fn the_committed_catalog_is_fresh() {
    let rendered = render().expect("render the ops catalog");
    let path = workspace_root().join("opscatalog/src/generated.rs");
    let committed = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    assert!(
        rendered == committed,
        "opscatalog/src/generated.rs is stale against the live #[http] op surface: \
         run cargo run -p opscatalog-gen"
    );
}

/// The retarget must not weaken the didn't-forget check for a SERVED domain: dropping one
/// real entry from the hand-list still dies, naming it. Runs against the real `api/` tree,
/// so it also proves `rpc_modules_from_fs_at` still sees every served domain's traits.
#[test]
fn a_served_domain_dropped_from_the_hand_list_still_fails() {
    let all: Vec<&'static str> = rpc_modules().iter().map(|(label, _, _)| *label).collect();
    for dropped in &all {
        let kept: Vec<&'static str> = all.iter().copied().filter(|l| l != dropped).collect();
        let error =
            self_check_rpc_list(&kept).expect_err("dropping a served domain's rpc module must fail the self-check");
        let message = format!("{error:#}");
        assert!(
            message.contains(&format!("MISSING from rpc_modules(): {dropped}")),
            "error must name {dropped}: {message}"
        );
    }
}

/// The complement: the real hand-list matches the real served tree.
#[test]
fn the_committed_hand_list_matches_the_served_tree() {
    let all: Vec<&'static str> = rpc_modules().iter().map(|(label, _, _)| *label).collect();
    self_check_rpc_list(&all).expect("committed hand-list must match api/*/api of served domains");
}

fn synthetic_root(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "opscatalog-gen-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write_rpc_domain(root: &Path, domain: &str, crate_name: &str, served: bool) {
    let api = root.join("api").join(domain).join("api");
    std::fs::create_dir_all(api.join("src")).unwrap();
    std::fs::write(api.join("Cargo.toml"), format!("[package]\nname = \"{crate_name}\"\n")).unwrap();
    std::fs::write(
        api.join("src").join("lib.rs"),
        "#[rpc(prefix = \"x\")]\npub trait Demo {\n}\n",
    )
    .unwrap();
    if served {
        let module = root.join("modules").join(domain);
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("Cargo.toml"), "").unwrap();
    }
}

/// The retarget's proof, independent of what is on disk in this repo (the real-tree
/// tests above only distinguish "filtered" from "unfiltered" while some contract-only
/// domain happens to exist under `api/` -- the day `modules/groups` lands, deleting the
/// served filter from `rpc_modules_from_fs_at` would break neither of them). Builds a
/// synthetic root with one served domain and one contract-only domain (contracts under
/// `api/`, no `modules/` dir) and pins that the contract-only trait lands in
/// `unserved` (never `served`), and that including it in the hand-list produces the
/// STALE-with-domain message rather than the MISSING demand a lost filter would emit.
#[test]
fn a_contract_only_domain_lands_in_unserved_not_demanded_as_missing() {
    let root = synthetic_root("served-split");
    write_rpc_domain(&root, "served", "servedapi", true);
    write_rpc_domain(&root, "contractonly", "contractonlyapi", false);

    let served_label = "servedapi::demo_rpc";
    let contractonly_label = "contractonlyapi::demo_rpc";

    let found = rpc_modules_from_fs_at(&root).unwrap();
    assert!(
        found.served.contains(served_label),
        "served domain's trait must land in `served`: {:?}",
        found.served
    );
    assert_eq!(
        found.unserved.get(contractonly_label),
        Some(&"contractonly".to_string()),
        "contract-only domain's trait must land in `unserved` naming its api/ dir: {:?}",
        found.unserved
    );

    // Listing only the served label is sufficient -- the contract-only trait is not
    // demanded as MISSING.
    self_check_rpc_list_at(&root, &[served_label])
        .expect("a contract-only domain's trait must not be demanded in the hand-list");

    // Listing the contract-only label too (as if someone had hand-added it) must fail
    // with the STALE-with-domain message, not silently pass and never with MISSING.
    let error = self_check_rpc_list_at(&root, &[served_label, contractonly_label])
        .expect_err("a hand-listed contract-only trait must fail the self-check");
    let message = format!("{error:#}");
    assert!(
        message.contains(&format!("STALE in rpc_modules(): {contractonly_label}"))
            && message.contains("no modules/contractonly"),
        "error must name the STALE-with-domain message for {contractonly_label}: {message}"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// A row renders its declared success status and its path args next to the route, so
/// `OpInfo::success` is the gateway's `#[http(success = …)]` and `OpInfo::path_args` its
/// `#[http(path_args(…))]`, not hand copies.
#[test]
fn a_row_renders_its_declared_success_status_and_path_args() {
    let rows = [Row {
        method: "demo.create".to_string(),
        verb: "POST".to_string(),
        path: "/demo/{id}".to_string(),
        auth: "user",
        success: 201,
        path_args: vec![("demo_id".to_string(), "id".to_string())],
    }];
    let rendered = render_rows(&rows);
    let expected = concat!(
        "    OpInfo { method: \"demo.create\", verb: \"POST\", path: \"/demo/{id}\", ",
        "auth: \"user\", success: 201, path_args: &[(\"demo_id\", \"id\")] },\n",
    );
    assert!(rendered.contains(expected), "{rendered}");
}

/// Every served op carries a real 2xx success status (none left at 0), the one a demoseed call
/// must answer to count the op covered.
#[test]
fn every_collected_row_has_a_2xx_success_status() {
    let rows = collect_rows().expect("collect the served ops");
    assert!(!rows.is_empty());
    for row in &rows {
        assert!(
            (200..300).contains(&row.success),
            "{} has success {}",
            row.method,
            row.success
        );
    }
}

/// Every served op's path args name exactly the `{wildcard}` segments of its path, sorted by
/// param, so a client filling the path from `OpInfo::path_args` never misses or invents one.
#[test]
fn every_collected_row_maps_each_path_wildcard_once() {
    let rows = collect_rows().expect("collect the served ops");
    for row in &rows {
        let mut wildcards: Vec<&str> = row
            .path
            .split('/')
            .filter_map(|segment| segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
            .collect();
        let mut mapped: Vec<&str> = row.path_args.iter().map(|(_, wildcard)| wildcard.as_str()).collect();
        wildcards.sort_unstable();
        mapped.sort_unstable();
        assert_eq!(mapped, wildcards, "{} {}", row.method, row.path);
        assert!(
            row.path_args.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "{} path_args unsorted",
            row.method
        );
    }
}
