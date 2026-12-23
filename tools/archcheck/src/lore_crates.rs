//! Rule 25: Lore's own crates (the git dependency on Epic's `lore`) are named by `core/loreclient`
//! alone, so their types stay out of every other crate.

const OWNER: &str = "core/loreclient/Cargo.toml";

/// The packages of Lore's workspace at v0.16.0, for a source whose repository has another name.
const LORE_PACKAGES: [&str; 21] = [
    "lore",
    "lore-aws",
    "lore-base",
    "lore-capi",
    "lore-chaos-client",
    "lore-client",
    "lore-credential",
    "lore-error-set",
    "lore-error-set-macro",
    "lore-fuse",
    "lore-hashicorp",
    "lore-integration-tests",
    "lore-io",
    "lore-macro",
    "lore-notification",
    "lore-proto",
    "lore-revision",
    "lore-server",
    "lore-storage",
    "lore-telemetry",
    "lore-transport",
];

/// Whether `source` is a git repository named `lore`, under any host, owner, scheme or letter case.
fn is_lore_repository(source: &str) -> bool {
    let Some(url) = source.strip_prefix("git+") else {
        return false;
    };
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let name = url.trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or_default();
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".git").unwrap_or(&name) == "lore"
}

/// One violation per dependency, of any kind, on a crate of Lore's outside [`OWNER`].
pub(crate) fn lore_crate_violations(ws: &str, packages: &[serde_json::Value]) -> Vec<String> {
    let mut violations = Vec::new();
    for pkg in packages {
        let manifest = pkg["manifest_path"].as_str().unwrap_or_default();
        let place = crate::member_rel(ws, manifest).unwrap_or_default();
        if place == OWNER {
            continue;
        }
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            let name = dep["name"].as_str().unwrap_or_default();
            if LORE_PACKAGES.contains(&name) || dep["source"].as_str().is_some_and(is_lore_repository) {
                violations.push(format!(
                    "{place} depends on Lore's crate `{name}`; only {OWNER} may (rule 25)"
                ));
            }
        }
    }
    violations
}
