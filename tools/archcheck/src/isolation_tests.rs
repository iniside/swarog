//! Rule 24: the portal and the tracker CLI depend on no workspace crate beyond their allowance,
//! nothing depends on either, and a shared/ crate depends on no workspace crate but another
//! shared/ crate and on no tokio, tonic or sqlx.

use super::{isolation_violations, parse_lock, runtime_path, Lock, ISOLATED};
use crate::tests::assert_refused;
use crate::{classify, Kind};

// --- Rule 24: the Lore portal stays outside Swarog --------------------------------

#[test]
fn classifies_the_portal_manifest() {
    assert!(matches!(classify("/repo", "/repo/portal/Cargo.toml"), Kind::Portal));
    assert!(matches!(
        classify(r"C:\repo", r"C:\repo\portal\Cargo.toml"),
        Kind::Portal
    ));
    assert_refused("/repo/portal/sub/Cargo.toml", "portal/sub/Cargo.toml");
}

/// A workspace at `/repo` with the portal (dependencies `portal_deps` as `(name, kind)`),
/// `lore-wire`, core `app`, a tool depending on `tool_deps`, the tracker CLI (no dependencies),
/// the shared/ crates `lorefragment` and `othershared`, lorehub's contract crate `lorehubapi` and the
/// module crate `alpha`.
fn portal_workspace(
    portal_deps: &[(&str, Option<&str>)],
    tool_deps: &[(&str, Option<&str>)],
) -> Vec<serde_json::Value> {
    let deps = |list: &[(&str, Option<&str>)]| -> Vec<serde_json::Value> {
        list.iter()
            .map(|(name, kind)| serde_json::json!({ "name": name, "kind": kind }))
            .collect()
    };
    vec![
        serde_json::json!({ "name": "portal", "manifest_path": "/repo/portal/Cargo.toml",
                            "dependencies": deps(portal_deps) }),
        serde_json::json!({ "name": "lore-wire", "manifest_path": "/repo/vendor/lore-wire/Cargo.toml",
                            "dependencies": [] }),
        serde_json::json!({ "name": "app", "manifest_path": "/repo/core/app/Cargo.toml",
                            "dependencies": [] }),
        serde_json::json!({ "name": "tool", "manifest_path": "/repo/tools/tool/Cargo.toml",
                            "dependencies": deps(tool_deps) }),
        serde_json::json!({ "name": "tracker-cli",
                            "manifest_path": "/repo/tools/tracker-cli/Cargo.toml",
                            "dependencies": [] }),
        serde_json::json!({ "name": "lorefragment",
                            "manifest_path": "/repo/shared/lore-fragment/Cargo.toml",
                            "dependencies": [] }),
        serde_json::json!({ "name": "lorehubapi", "manifest_path": "/repo/api/lorehub/api/Cargo.toml",
                            "dependencies": [] }),
        serde_json::json!({ "name": "othershared", "manifest_path": "/repo/shared/other/Cargo.toml",
                            "dependencies": [] }),
        serde_json::json!({ "name": "alpha", "manifest_path": "/repo/modules/alpha/Cargo.toml",
                            "dependencies": [] }),
    ]
}

#[test]
fn a_portal_depending_on_lore_wire_shared_crates_and_external_crates_passes() {
    let portal = [
        ("lore-wire", None),
        ("lorefragment", None),
        ("othershared", Some("dev")),
        ("axum", None),
        ("tower", Some("dev")),
    ];
    // A shared crate is not isolated itself: another crate may share it with the portal.
    let pkgs = portal_workspace(&portal, &[("lorefragment", None)]);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_portal_depending_on_another_workspace_crate_is_a_violation_at_every_kind() {
    // `app` is a core member, `tool` a non-core one, `lorehubapi` a contract crate: the portal is
    // allowed lore-wire and the shared/ crates only.
    for dep in ["app", "tool", "lorehubapi"] {
        for kind in [None, Some("build"), Some("dev")] {
            let pkgs = portal_workspace(&[("lore-wire", None), ("lorefragment", None), (dep, kind)], &[]);
            let v = isolation_violations("/repo", &pkgs, Some(&lock()));
            assert_eq!(v.len(), 1, "{dep} {kind:?}: {v:?}");
            let want = format!("portal (portal/) depends on workspace crate `{dep}`");
            assert!(v[0].contains(&want), "{v:?}");
        }
    }
}

#[test]
fn a_crate_depending_on_the_portal_is_a_violation_at_every_kind() {
    for kind in [None, Some("build"), Some("dev")] {
        let pkgs = portal_workspace(&[], &[("portal", kind)]);
        let v = isolation_violations("/repo", &pkgs, Some(&lock()));
        assert_eq!(v.len(), 1, "{kind:?}: {v:?}");
        assert!(v[0].contains("tool depends on the portal crate `portal`"), "{v:?}");
    }
}

#[test]
fn a_workspace_without_a_portal_member_is_a_violation() {
    let mut pkgs = portal_workspace(&[], &[]);
    pkgs.remove(0);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].contains("no workspace member is at portal/Cargo.toml"), "{v:?}");
}

/// A Cargo.lock: `reqwest` reaches `tokio` through `hyper` (each entry form: a bare name, a name
/// and version, a name, version and source; a one-line list); `lz4_flex` and `serde` reach no runtime.
const LOCK: &str = r#"version = 4

[[package]]
name = "hyper"
version = "1.5.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "tokio 1.40.0 (registry+https://github.com/rust-lang/crates.io-index)",
]

[[package]]
name = "lz4_flex"
version = "0.14.0"

[[package]]
name = "reqwest"
version = "0.12.0"
dependencies = [
 "hyper",
 "serde 1.0.0",
]

[[package]]
name = "serde"
version = "1.0.0"

[[package]]
name = "sqlx-core"
version = "0.8.0"

[[package]]
name = "tokio"
version = "1.40.0"

[[package]]
name = "tokio-postgres"
version = "0.7.0"
dependencies = ["tokio"]
"#;

fn lock() -> Lock {
    parse_lock(LOCK)
}

/// `portal_workspace` with `crate_name` (a shared/ crate or lore-wire) depending on `deps`.
fn allowed_workspace(crate_name: &str, deps: &[(&str, Option<&str>)]) -> Vec<serde_json::Value> {
    let mut pkgs = portal_workspace(&[("lore-wire", None), ("lorefragment", None)], &[]);
    let deps: Vec<serde_json::Value> = deps
        .iter()
        .map(|(name, kind)| serde_json::json!({ "name": name, "kind": kind }))
        .collect();
    let pkg = pkgs
        .iter_mut()
        .find(|p| p["name"] == crate_name)
        .expect("a fixture crate");
    pkg["dependencies"] = serde_json::Value::Array(deps);
    pkgs
}

#[test]
fn classifies_a_shared_manifest() {
    let kind = classify("/repo", "/repo/shared/lore-fragment/Cargo.toml");
    assert!(matches!(kind, Kind::Shared(ref n) if n == "lore-fragment"), "{kind:?}");
    let kind = classify(r"C:\repo", r"C:\repo\shared\lore-fragment\Cargo.toml");
    assert!(matches!(kind, Kind::Shared(ref n) if n == "lore-fragment"), "{kind:?}");
}

#[test]
fn a_shared_crate_depending_on_a_workspace_crate_is_a_violation_at_normal_and_build_kind() {
    // `othershared` is on no isolated member's list: the shared rule is keyed on the kind.
    for (crate_name, dir) in [("lorefragment", "lore-fragment"), ("othershared", "other")] {
        for kind in [None, Some("build")] {
            let pkgs = allowed_workspace(crate_name, &[("lz4_flex", None), ("app", kind)]);
            let v = isolation_violations("/repo", &pkgs, Some(&lock()));
            assert_eq!(v.len(), 1, "{crate_name} {kind:?}: {v:?}");
            let want = format!("{crate_name} (shared/{dir}/) depends on workspace crate `app`");
            assert!(v[0].contains(&want), "{v:?}");
            assert!(v[0].contains("a shared/ crate depends"), "{v:?}");
        }
    }
}

#[test]
fn a_shared_crate_depending_on_any_non_shared_workspace_crate_is_a_violation() {
    // Core, a tool, a contract crate, a module and the vendored wire: only shared/ crates are allowed.
    for dep in ["app", "tool", "lorehubapi", "alpha", "lore-wire"] {
        for kind in [None, Some("build")] {
            let pkgs = allowed_workspace("othershared", &[(dep, kind)]);
            let v = isolation_violations("/repo", &pkgs, Some(&lock()));
            assert_eq!(v.len(), 1, "{dep} {kind:?}: {v:?}");
            let want = format!("othershared (shared/other/) depends on workspace crate `{dep}`");
            assert!(v[0].contains(&want), "{v:?}");
        }
    }
}

#[test]
fn a_shared_crate_depending_on_a_workspace_crate_at_dev_kind_passes() {
    let pkgs = allowed_workspace("lorefragment", &[("app", Some("dev")), ("tokio", Some("dev"))]);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_shared_crate_depending_on_another_shared_crate_passes() {
    let pkgs = allowed_workspace("lorefragment", &[("othershared", None), ("othershared", Some("build"))]);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_shared_crate_depending_on_a_runtime_crate_is_a_violation() {
    for dep in ["tokio", "tonic", "sqlx"] {
        for kind in [None, Some("build")] {
            let pkgs = allowed_workspace("lorefragment", &[(dep, kind)]);
            let v = isolation_violations("/repo", &pkgs, Some(&lock()));
            assert_eq!(v.len(), 1, "{dep} {kind:?}: {v:?}");
            let want = format!("lorefragment (shared/lore-fragment/) depends on `{dep}`");
            assert!(v[0].contains(&want), "{v:?}");
        }
    }
}

#[test]
fn a_shared_crate_reaching_a_runtime_through_the_lock_is_one_violation_per_dependency() {
    for (dep, reached, path) in [
        ("reqwest", "tokio", "reqwest -> hyper -> tokio"),
        ("tokio-postgres", "tokio-postgres", ""),
        ("sqlx-core", "sqlx-core", ""),
    ] {
        for kind in [None, Some("build")] {
            let pkgs = allowed_workspace("lorefragment", &[("lz4_flex", None), (dep, kind)]);
            let v = isolation_violations("/repo", &pkgs, Some(&lock()));
            assert_eq!(v.len(), 1, "{dep} {kind:?}: {v:?}");
            let want = format!("lorefragment (shared/lore-fragment/) depends on `{dep}`");
            assert!(v[0].contains(&want), "{v:?}");
            if !path.is_empty() {
                assert!(
                    v[0].contains(&format!("reaches `{reached}` in Cargo.lock ({path})")),
                    "{v:?}"
                );
            }
        }
    }
}

#[test]
fn a_shared_crate_reaching_a_runtime_only_at_dev_kind_or_not_at_all_passes() {
    let pkgs = allowed_workspace(
        "lorefragment",
        &[("lz4_flex", None), ("serde", None), ("reqwest", Some("dev"))],
    );
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_missing_lock_or_a_dependency_it_does_not_list_is_a_violation() {
    let pkgs = allowed_workspace("lorefragment", &[("lz4_flex", None)]);
    let v = isolation_violations("/repo", &pkgs, None);
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].contains("no Cargo.lock at the workspace root"), "{v:?}");

    let pkgs = allowed_workspace("lorefragment", &[("unlocked", None)]);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(
        v[0].contains("depends on `unlocked` (normal), which Cargo.lock does not list"),
        "{v:?}"
    );
}

#[test]
fn the_lock_parser_reads_every_entry_form() {
    let lock = lock();
    assert_eq!(lock["reqwest"], vec!["hyper".to_string(), "serde".to_string()]);
    assert_eq!(lock["hyper"], vec!["tokio".to_string()]);
    assert_eq!(lock["tokio-postgres"], vec!["tokio".to_string()]);
    assert!(lock["lz4_flex"].is_empty() && lock["serde"].is_empty(), "{lock:?}");
}

#[test]
fn the_lock_parser_reads_only_package_sections_and_a_list_closing_on_an_entry() {
    let text = r#"version = 4

[[package]]
name = "reqwest"
version = "0.12.0"
dependencies = [
 "hyper",
 "serde 1.0.0"]

[[package]]
name = "hyper"
version = "1.5.0"
dependencies = [ "tokio",
 "http" ]

[[patch.unused]]
name = "unused-patch"
version = "0.1.0"

[metadata]
name = "not-a-package"
"#;
    let lock = parse_lock(text);
    assert_eq!(lock["reqwest"], vec!["hyper".to_string(), "serde".to_string()]);
    assert_eq!(lock["hyper"], vec!["tokio".to_string(), "http".to_string()]);
    assert_eq!(lock.len(), 2, "only [[package]] names are locked packages: {lock:?}");
}

/// The committed Cargo.lock parses into the graph the rule walks: a shared crate's locked
/// dependencies are its manifest's direct ones, and reqwest reaches a runtime.
#[test]
fn the_committed_lock_parses_into_the_graph_the_rule_walks() {
    let lock = parse_lock(include_str!("../../../Cargo.lock"));
    let mut deps = lock["lorefragment"].clone();
    deps.sort();
    assert_eq!(deps, vec!["lz4_flex".to_string(), "ruzstd".to_string()]);
    let path = runtime_path(&lock, "reqwest").expect("the lock lists reqwest");
    assert!(path.is_some(), "reqwest reaches tokio in the committed lock");
}

#[test]
fn lore_wire_depending_on_a_workspace_crate_is_a_violation_but_tonic_is_not() {
    let pkgs = allowed_workspace("lore-wire", &[("tonic", None), ("lorehubapi", None)]);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(
        v[0].contains("portal reaches `lorehubapi` through `lore-wire`"),
        "{v:?}"
    );
}

// --- Rule 24: the tracker CLI shares only shared/ crates with Swarog --------------

#[test]
fn classifies_the_tracker_cli_manifest() {
    let kind = classify("/repo", "/repo/tools/tracker-cli/Cargo.toml");
    assert!(matches!(kind, Kind::TrackerCli), "{kind:?}");
    let kind = classify(r"C:\repo", r"C:\repo\tools\tracker-cli\Cargo.toml");
    assert!(matches!(kind, Kind::TrackerCli), "{kind:?}");
    // Only the exact path: a nested or renamed crate is an ordinary tool.
    assert!(matches!(
        classify("/repo", "/repo/tools/tracker-cli/sub/Cargo.toml"),
        Kind::Other
    ));
    assert!(matches!(
        classify("/repo", "/repo/tools/tracker/Cargo.toml"),
        Kind::Other
    ));
}

/// Every [`ISOLATED`] entry's manifest classifies to a kind held to that same entry, so
/// the list, `classify` and `isolation` cannot drift apart.
#[test]
fn every_isolated_manifest_classifies_to_its_own_isolation() {
    for iso in ISOLATED {
        let kind = classify("/repo", &format!("/repo/{}", iso.manifest));
        let held = super::isolation(&kind).map(|h| h.manifest);
        assert_eq!(held, Some(iso.manifest), "{kind:?}");
    }
}

/// `portal_workspace` with the tracker CLI depending on `cli_deps`.
fn cli_workspace(cli_deps: &[(&str, Option<&str>)]) -> Vec<serde_json::Value> {
    let mut pkgs = portal_workspace(&[], &[]);
    let deps: Vec<serde_json::Value> = cli_deps
        .iter()
        .map(|(name, kind)| serde_json::json!({ "name": name, "kind": kind }))
        .collect();
    pkgs[4]["dependencies"] = serde_json::Value::Array(deps);
    pkgs
}

#[test]
fn a_tracker_cli_depending_on_external_crates_passes() {
    let pkgs = cli_workspace(&[("reqwest", None), ("serde", None), ("serde_json", Some("dev"))]);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_tracker_cli_depending_on_a_shared_crate_passes_at_every_kind() {
    for kind in [None, Some("build"), Some("dev")] {
        let pkgs = cli_workspace(&[("reqwest", None), ("lorefragment", kind), ("othershared", kind)]);
        let v = isolation_violations("/repo", &pkgs, Some(&lock()));
        assert!(v.is_empty(), "{kind:?}: {v:?}");
    }
}

#[test]
fn a_tracker_cli_depending_on_a_non_shared_workspace_crate_is_a_violation_at_every_kind() {
    // `lore-wire` is the portal's allowance, not the CLI's; `app` is core, `tool` a tool, `alpha` a
    // module crate, `lorehubapi` a contract crate.
    for dep in ["lore-wire", "app", "tool", "alpha", "lorehubapi"] {
        for kind in [None, Some("build"), Some("dev")] {
            let pkgs = cli_workspace(&[("reqwest", None), (dep, kind)]);
            let v = isolation_violations("/repo", &pkgs, Some(&lock()));
            assert_eq!(v.len(), 1, "{dep} {kind:?}: {v:?}");
            let want = format!("tracker-cli (tools/tracker-cli/) depends on workspace crate `{dep}`");
            assert!(v[0].contains(&want), "{v:?}");
        }
    }
}

#[test]
fn a_crate_depending_on_the_tracker_cli_is_a_violation_at_every_kind() {
    for kind in [None, Some("build"), Some("dev")] {
        let pkgs = portal_workspace(&[], &[("tracker-cli", kind)]);
        let v = isolation_violations("/repo", &pkgs, Some(&lock()));
        assert_eq!(v.len(), 1, "{kind:?}: {v:?}");
        assert!(
            v[0].contains("tool depends on the tracker CLI crate `tracker-cli`"),
            "{v:?}"
        );
    }
}

#[test]
fn a_portal_and_tracker_cli_depending_on_each_other_are_both_refused() {
    let mut pkgs = cli_workspace(&[("portal", None)]);
    pkgs[0]["dependencies"] = serde_json::json!([{ "name": "tracker-cli", "kind": null }]);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(
        v.iter()
            .any(|m| m.contains("tracker-cli (tools/tracker-cli/) depends on workspace crate `portal`")),
        "{v:?}"
    );
    assert!(
        v.iter()
            .any(|m| m.contains("portal (portal/) depends on workspace crate `tracker-cli`")),
        "{v:?}"
    );
}

#[test]
fn a_workspace_without_a_tracker_cli_member_is_a_violation() {
    let mut pkgs = portal_workspace(&[], &[]);
    pkgs.remove(4);
    let v = isolation_violations("/repo", &pkgs, Some(&lock()));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(
        v[0].contains("no workspace member is at tools/tracker-cli/Cargo.toml"),
        "{v:?}"
    );
}
