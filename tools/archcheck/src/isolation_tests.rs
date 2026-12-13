//! Rule 24: the portal and the tracker CLI depend on no workspace crate beyond their allowance,
//! nothing depends on either, and a shared/ crate depends on no workspace crate but another
//! shared/ crate and on no tokio, tonic or sqlx.

use super::{isolation_violations, ISOLATED};
use crate::tests::assert_refused;
use crate::{classify, Kind};

// --- Rule 24: the Lore portal stays outside Swarog --------------------------------

#[test]
fn classifies_the_portal_manifest() {
    assert!(matches!(classify("/repo", "/repo/portal/Cargo.toml"), Kind::Portal));
    assert!(matches!(classify(r"C:\repo", r"C:\repo\portal\Cargo.toml"), Kind::Portal));
    assert_refused("/repo/portal/sub/Cargo.toml", "portal/sub/Cargo.toml");
}

/// A workspace at `/repo` with the portal (dependencies `portal_deps` as `(name, kind)`),
/// `lore-wire`, core `app`, a tool depending on `tool_deps`, the tracker CLI (no dependencies),
/// the shared/ crates `lorefragment` and `othershared`, and lore's contract crate `loreapi`.
fn portal_workspace(portal_deps: &[(&str, Option<&str>)], tool_deps: &[(&str, Option<&str>)])
    -> Vec<serde_json::Value> {
    let deps = |list: &[(&str, Option<&str>)]| -> Vec<serde_json::Value> {
        list.iter().map(|(name, kind)| serde_json::json!({ "name": name, "kind": kind })).collect()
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
        serde_json::json!({ "name": "loreapi", "manifest_path": "/repo/api/lore/api/Cargo.toml",
                            "dependencies": [] }),
        serde_json::json!({ "name": "othershared", "manifest_path": "/repo/shared/other/Cargo.toml",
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
    let v = isolation_violations("/repo", &pkgs);
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_portal_depending_on_another_workspace_crate_is_a_violation_at_every_kind() {
    // `app` is a core member, `tool` a non-core one, `loreapi` a contract crate: the portal is
    // allowed lore-wire and the shared/ crates only.
    for dep in ["app", "tool", "loreapi"] {
        for kind in [None, Some("build"), Some("dev")] {
            let pkgs = portal_workspace(&[("lore-wire", None), ("lorefragment", None), (dep, kind)], &[]);
            let v = isolation_violations("/repo", &pkgs);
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
        let v = isolation_violations("/repo", &pkgs);
        assert_eq!(v.len(), 1, "{kind:?}: {v:?}");
        assert!(v[0].contains("tool depends on the portal crate `portal`"), "{v:?}");
    }
}

#[test]
fn a_workspace_without_a_portal_member_is_a_violation() {
    let mut pkgs = portal_workspace(&[], &[]);
    pkgs.remove(0);
    let v = isolation_violations("/repo", &pkgs);
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].contains("no workspace member is at portal/Cargo.toml"), "{v:?}");
}

/// `portal_workspace` with `crate_name` (a shared/ crate or lore-wire) depending on `deps`.
fn allowed_workspace(crate_name: &str, deps: &[(&str, Option<&str>)]) -> Vec<serde_json::Value> {
    let mut pkgs = portal_workspace(&[("lore-wire", None), ("lorefragment", None)], &[]);
    let deps: Vec<serde_json::Value> =
        deps.iter().map(|(name, kind)| serde_json::json!({ "name": name, "kind": kind })).collect();
    let pkg = pkgs.iter_mut().find(|p| p["name"] == crate_name).expect("a fixture crate");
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
            let v = isolation_violations("/repo", &pkgs);
            assert_eq!(v.len(), 1, "{crate_name} {kind:?}: {v:?}");
            let want = format!("{crate_name} (shared/{dir}/) depends on workspace crate `app`");
            assert!(v[0].contains(&want), "{v:?}");
            assert!(v[0].contains("a shared/ crate depends"), "{v:?}");
        }
    }
}

#[test]
fn a_shared_crate_depending_on_a_workspace_crate_at_dev_kind_passes() {
    let pkgs = allowed_workspace("lorefragment", &[("app", Some("dev")), ("tokio", Some("dev"))]);
    let v = isolation_violations("/repo", &pkgs);
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_shared_crate_depending_on_another_shared_crate_passes() {
    let pkgs = allowed_workspace("lorefragment", &[("othershared", None), ("othershared", Some("build"))]);
    let v = isolation_violations("/repo", &pkgs);
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_shared_crate_depending_on_a_runtime_crate_is_a_violation() {
    for dep in ["tokio", "tonic", "sqlx"] {
        for kind in [None, Some("build")] {
            let pkgs = allowed_workspace("lorefragment", &[(dep, kind)]);
            let v = isolation_violations("/repo", &pkgs);
            assert_eq!(v.len(), 1, "{dep} {kind:?}: {v:?}");
            let want = format!("lorefragment (shared/lore-fragment/) depends on `{dep}`");
            assert!(v[0].contains(&want), "{v:?}");
        }
    }
}

#[test]
fn lore_wire_depending_on_a_workspace_crate_is_a_violation_but_tonic_is_not() {
    let pkgs = allowed_workspace("lore-wire", &[("tonic", None), ("loreapi", None)]);
    let v = isolation_violations("/repo", &pkgs);
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].contains("portal reaches `loreapi` through `lore-wire`"), "{v:?}");
}

// --- Rule 24: the tracker CLI shares no crate with Swarog -------------------------

#[test]
fn classifies_the_tracker_cli_manifest() {
    let kind = classify("/repo", "/repo/tools/tracker-cli/Cargo.toml");
    assert!(matches!(kind, Kind::TrackerCli), "{kind:?}");
    let kind = classify(r"C:\repo", r"C:\repo\tools\tracker-cli\Cargo.toml");
    assert!(matches!(kind, Kind::TrackerCli), "{kind:?}");
    // Only the exact path: a nested or renamed crate is an ordinary tool.
    assert!(matches!(classify("/repo", "/repo/tools/tracker-cli/sub/Cargo.toml"), Kind::Other));
    assert!(matches!(classify("/repo", "/repo/tools/tracker/Cargo.toml"), Kind::Other));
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
    let v = isolation_violations("/repo", &pkgs);
    assert!(v.is_empty(), "{v:?}");
}

#[test]
fn a_tracker_cli_depending_on_a_workspace_crate_is_a_violation_at_every_kind() {
    // `lore-wire` and the shared/ crates are the portal's allowance, not the CLI's; `app` core,
    // `tool` a tool.
    for dep in ["lore-wire", "lorefragment", "app", "tool"] {
        for kind in [None, Some("build"), Some("dev")] {
            let pkgs = cli_workspace(&[("reqwest", None), (dep, kind)]);
            let v = isolation_violations("/repo", &pkgs);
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
        let v = isolation_violations("/repo", &pkgs);
        assert_eq!(v.len(), 1, "{kind:?}: {v:?}");
        assert!(v[0].contains("tool depends on the tracker CLI crate `tracker-cli`"), "{v:?}");
    }
}

#[test]
fn a_portal_and_tracker_cli_depending_on_each_other_are_both_refused() {
    let mut pkgs = cli_workspace(&[("portal", None)]);
    pkgs[0]["dependencies"] = serde_json::json!([{ "name": "tracker-cli", "kind": null }]);
    let v = isolation_violations("/repo", &pkgs);
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(v.iter().any(|m| m.contains("tracker-cli (tools/tracker-cli/) depends on workspace crate `portal`")), "{v:?}");
    assert!(v.iter().any(|m| m.contains("portal (portal/) depends on workspace crate `tracker-cli`")), "{v:?}");
}

#[test]
fn a_workspace_without_a_tracker_cli_member_is_a_violation() {
    let mut pkgs = portal_workspace(&[], &[]);
    pkgs.remove(4);
    let v = isolation_violations("/repo", &pkgs);
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].contains("no workspace member is at tools/tracker-cli/Cargo.toml"), "{v:?}");
}
