//! Rule 24: the members kept outside Swarog, the workspace crates each may depend on, the
//! shared/ crates they may share with it, and the check.

use std::collections::{HashMap, HashSet};

use crate::{classify, Kind};

/// A member rule 24 keeps outside Swarog: it depends on no workspace crate but
/// `allowed` (and the shared/ crates, when `shared`), at every dependency kind, and no
/// workspace crate depends on it.
pub(crate) struct Isolation {
    /// What the messages call it.
    label: &'static str,
    /// Its manifest, relative to the workspace root; [`classify`] matches it exactly.
    pub(crate) manifest: &'static str,
    /// The workspace crates it may depend on beside the shared/ crates.
    allowed: &'static [&'static str],
    /// Whether it may depend on any [`Kind::Shared`] crate.
    shared: bool,
    /// Why: the rule's own text, ending the dependency message.
    why: &'static str,
}

impl Isolation {
    /// Whether the member may depend on the workspace crate `name` of kind `kind`.
    fn allows(&self, name: &str, kind: &Kind) -> bool {
        self.allowed.contains(&name) || (self.shared && matches!(kind, Kind::Shared(_)))
    }
}

/// The runtime crates a [`Kind::Shared`] crate never depends on at normal or build kind.
const RUNTIME: [&str; 3] = ["tokio", "tonic", "sqlx"];

/// The shared rule's own text, ending its messages.
const SHARED_WHY: &str = "a shared/ crate depends at normal or build kind on no workspace crate \
                          but another shared/ crate, and on no tokio, tonic or sqlx";

/// The Lore portal: the vendored Lore wire and the shared/ crates are its workspace
/// dependencies.
pub(crate) const PORTAL: Isolation = Isolation {
    label: "portal",
    manifest: "portal/Cargo.toml",
    allowed: &["lore-wire"],
    shared: true,
    why: "the portal's only workspace dependencies are `lore-wire` and shared/ crates; it \
          reaches Swarog over the public OIDC endpoints and loreserver over gRPC",
};

/// The tracker CLI: it shares no crate with Swarog, so a contract drift shows up only
/// through its route-table check, never as a silent shared type.
pub(crate) const TRACKER_CLI: Isolation = Isolation {
    label: "tracker CLI",
    manifest: "tools/tracker-cli/Cargo.toml",
    allowed: &[],
    shared: false,
    why: "the tracker CLI depends on no workspace crate; it reaches Swarog only over the \
          gateway's HTTP API",
};

/// Every member rule 24 isolates, each checked to exist.
pub(crate) const ISOLATED: [&Isolation; 2] = [&PORTAL, &TRACKER_CLI];

/// The [`Isolation`] a member of this kind is held to, if any.
fn isolation(kind: &Kind) -> Option<&'static Isolation> {
    match kind {
        Kind::Portal => Some(&PORTAL),
        Kind::TrackerCli => Some(&TRACKER_CLI),
        _ => None,
    }
}

/// Rule 24: the [`ISOLATED`] members stay outside Swarog. Each depends, over every
/// dependency kind (normal, build and dev), on no workspace crate it does not
/// [`Isolation::allows`], and no workspace crate depends on it, at any kind either. Each
/// crate on an `allowed` list depends at normal or build kind on no workspace crate, so the
/// member cannot reach Swarog through it. The shared rule: every [`Kind::Shared`] crate
/// depends at normal or build kind on no workspace crate but another shared crate, and on
/// none of [`RUNTIME`], so a member allowed the shared crates cannot reach Swarog or a
/// runtime through them. A workspace missing an isolated member fails too, so a moved or
/// renamed member cannot leave this rule checking nothing.
pub(crate) fn isolation_violations(ws: &str, packages: &[serde_json::Value]) -> Vec<String> {
    let kinds: HashMap<&str, Kind> = packages
        .iter()
        .map(|pkg| {
            let name = pkg["name"].as_str().unwrap_or_default();
            (name, classify(ws, pkg["manifest_path"].as_str().unwrap_or_default()))
        })
        .collect();
    let mut violations = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for pkg in packages {
        let name = pkg["name"].as_str().unwrap_or_default();
        let own_kind = kinds.get(name);
        let own = own_kind.and_then(isolation);
        // Its directory under shared/, when it is a shared crate.
        let shared = match own_kind {
            Some(Kind::Shared(dir)) => Some(dir.as_str()),
            _ => None,
        };
        seen.extend(own.map(|iso| iso.manifest));
        // The isolated members this crate is on the `allowed` list of: held at its normal and
        // build edges.
        let carriers: Vec<&Isolation> =
            ISOLATED.iter().copied().filter(|iso| iso.allowed.contains(&name)).collect();
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            let dep_name = dep["name"].as_str().unwrap_or_default();
            let edge = dep["kind"].as_str().unwrap_or("normal");
            let shipped = edge != "dev";
            if let (Some(dir), true) = (shared, shipped && RUNTIME.contains(&dep_name)) {
                violations.push(format!(
                    "{name} (shared/{dir}/) depends on `{dep_name}` ({edge}) — {SHARED_WHY}"
                ));
            }
            let Some(dep_kind) = kinds.get(dep_name) else {
                continue; // not a workspace crate
            };
            if let (Some(dir), true) = (shared, shipped && !matches!(dep_kind, Kind::Shared(_))) {
                violations.push(format!(
                    "{name} (shared/{dir}/) depends on workspace crate `{dep_name}` ({edge}) — \
                     {SHARED_WHY}"
                ));
            }
            if shipped && isolation(dep_kind).is_none() {
                for iso in &carriers {
                    violations.push(format!(
                        "{} reaches `{dep_name}` through `{name}` ({edge}) — a crate the {} may \
                         depend on depends on no workspace crate at normal or build kind",
                        iso.label, iso.label
                    ));
                }
            }
            if let Some(iso) = own {
                if !iso.allows(dep_name, dep_kind) {
                    let dir = iso.manifest.trim_end_matches("Cargo.toml");
                    violations.push(format!(
                        "{name} ({dir}) depends on workspace crate `{dep_name}` ({edge}) — {}",
                        iso.why
                    ));
                }
            } else if let Some(iso) = isolation(dep_kind) {
                let dir = iso.manifest.trim_end_matches("Cargo.toml");
                violations.push(format!(
                    "{name} depends on the {} crate `{dep_name}` ({edge}) — nothing in the \
                     workspace depends on {dir}",
                    iso.label
                ));
            }
        }
    }
    for iso in ISOLATED {
        if !seen.contains(iso.manifest) {
            violations.push(format!(
                "no workspace member is at {} — rule 24 ({} isolation) would check nothing; \
                 restore the member or move the rule with it",
                iso.manifest, iso.label
            ));
        }
    }
    violations
}

#[cfg(test)]
#[path = "isolation_tests.rs"]
mod tests;
