//! Rule 24: the members kept outside Swarog, the workspace crates each may depend on, the
//! shared/ crates they may share with it, the Cargo.lock graph the shared rule walks, and the
//! check.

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

/// The runtime families a [`Kind::Shared`] crate never reaches at normal or build kind: each
/// name itself and every crate named `<name>-…` (`tokio-postgres`, `sqlx-core`).
const RUNTIME: [&str; 3] = ["tokio", "tonic", "sqlx"];

/// The shared rule's own text, ending its messages.
const SHARED_WHY: &str = "a shared/ crate depends at normal or build kind on no workspace crate \
                          but another shared/ crate, and reaches no tokio, tonic or sqlx crate \
                          (or one named tokio-…, tonic-…, sqlx-…) through Cargo.lock";

/// Cargo.lock's dependency graph by package name: each name's dependencies, every locked
/// version's unioned.
pub(crate) type Lock = HashMap<String, Vec<String>>;

/// The dependency graph of a Cargo.lock's text: each `[[package]]`'s `name` and the package
/// name (the first word) of each `dependencies` entry (`"name"`, `"name version"` or
/// `"name version (source)"`). Only `[[package]]` sections count: a `name` under any other
/// header (`[[patch.unused]]`, `[metadata]`) is not a locked package. A dependency list ends on
/// the line ending in `]`, which may hold an entry too.
pub(crate) fn parse_lock(text: &str) -> Lock {
    let mut lock = Lock::new();
    let mut name: Option<String> = None;
    let mut in_package = false;
    let mut in_deps = false;
    // The first word of every quoted string on `line`, added to `name`'s dependencies.
    let add = |lock: &mut Lock, name: &Option<String>, line: &str| {
        let Some(name) = name else { return };
        let deps = lock.entry(name.clone()).or_default();
        for quoted in line.split('"').skip(1).step_by(2) {
            if let Some(dep) = quoted.split_whitespace().next() {
                deps.push(dep.to_string());
            }
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if in_deps {
            in_deps = !line.ends_with(']');
            add(&mut lock, &name, line);
        } else if line.starts_with('[') {
            in_package = line == "[[package]]";
            name = None;
        } else if !in_package {
            continue;
        } else if let Some(value) = line.strip_prefix("name = ") {
            let value = value.trim_matches('"').to_string();
            lock.entry(value.clone()).or_default();
            name = Some(value);
        } else if let Some(rest) = line.strip_prefix("dependencies = [") {
            in_deps = !rest.trim_end().ends_with(']');
            add(&mut lock, &name, rest);
        }
    }
    lock
}

/// Whether `name` is a [`RUNTIME`] crate or one of its `<name>-…` family.
fn is_runtime(name: &str) -> bool {
    RUNTIME
        .iter()
        .any(|rt| name == *rt || name.strip_prefix(rt).is_some_and(|rest| rest.starts_with('-')))
}

/// The path from `start` (first) to the nearest [`is_runtime`] crate the locked graph reaches
/// from it, if any. `Err` when the lock does not list `start`.
fn runtime_path(lock: &Lock, start: &str) -> Result<Option<Vec<String>>, ()> {
    if !lock.contains_key(start) {
        return Err(());
    }
    let mut parent: HashMap<&str, &str> = HashMap::new();
    let mut queue = std::collections::VecDeque::from([start]);
    let mut seen: HashSet<&str> = HashSet::from([start]);
    while let Some(at) = queue.pop_front() {
        if is_runtime(at) {
            let mut path = vec![at.to_string()];
            let mut node = at;
            while let Some(up) = parent.get(node) {
                path.push(up.to_string());
                node = up;
            }
            path.reverse();
            return Ok(Some(path));
        }
        for next in lock.get(at).into_iter().flatten() {
            if seen.insert(next.as_str()) {
                parent.insert(next.as_str(), at);
                queue.push_back(next.as_str());
            }
        }
    }
    Ok(None)
}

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

/// The tracker CLI: it shares no Swarog crate but the shared/ ones (the plan format, owner
/// 2026-12-16), so a contract drift shows up through its route-table check, never as a silent
/// module or core type.
pub(crate) const TRACKER_CLI: Isolation = Isolation {
    label: "tracker CLI",
    manifest: "tools/tracker-cli/Cargo.toml",
    allowed: &[],
    shared: true,
    why: "the tracker CLI's only workspace dependencies are shared/ crates; it reaches Swarog \
          only over the gateway's HTTP API",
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
/// depends at normal or build kind on no workspace crate but another shared crate, and none
/// of its normal or build dependencies outside the workspace is or reaches, in `lock` (the
/// workspace's Cargo.lock), an [`is_runtime`] crate: one violation per such dependency, naming
/// the path. So a member allowed the shared crates cannot reach Swarog or a runtime through
/// them. The lock is the whole workspace's resolution, so a crate's features enabled by another
/// member widen its closure here: the walk over-approximates, never misses. No lock, or a
/// dependency it does not list, is a violation rather than a silent pass. A workspace missing
/// an isolated member fails too, so a moved or renamed member cannot leave this rule checking
/// nothing.
pub(crate) fn isolation_violations(ws: &str, packages: &[serde_json::Value], lock: Option<&Lock>) -> Vec<String> {
    let kinds: HashMap<&str, Kind> = packages
        .iter()
        .map(|pkg| {
            let name = pkg["name"].as_str().unwrap_or_default();
            (name, classify(ws, pkg["manifest_path"].as_str().unwrap_or_default()))
        })
        .collect();
    let mut violations = Vec::new();
    if lock.is_none() {
        violations.push(
            "no Cargo.lock at the workspace root — rule 24 cannot see what a shared/ crate's \
             dependencies reach; restore the committed lock"
                .to_string(),
        );
    }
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
        let carriers: Vec<&Isolation> = ISOLATED
            .iter()
            .copied()
            .filter(|iso| iso.allowed.contains(&name))
            .collect();
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            let dep_name = dep["name"].as_str().unwrap_or_default();
            let edge = dep["kind"].as_str().unwrap_or("normal");
            let shipped = edge != "dev";
            let Some(dep_kind) = kinds.get(dep_name) else {
                // Not a workspace crate: a shared crate's shipped edge is walked in the lock.
                if let (Some(dir), true) = (shared, shipped) {
                    let reached = if is_runtime(dep_name) {
                        Ok(None)
                    } else {
                        lock.map_or(Ok(None), |lock| runtime_path(lock, dep_name))
                    };
                    match reached {
                        Ok(None) if is_runtime(dep_name) => violations.push(format!(
                            "{name} (shared/{dir}/) depends on `{dep_name}` ({edge}) — {SHARED_WHY}"
                        )),
                        Ok(Some(path)) => violations.push(format!(
                            "{name} (shared/{dir}/) depends on `{dep_name}` ({edge}), which reaches \
                             `{}` in Cargo.lock ({}) — {SHARED_WHY}",
                            path.last().map(String::as_str).unwrap_or_default(),
                            path.join(" -> ")
                        )),
                        Ok(None) => {}
                        Err(()) => violations.push(format!(
                            "{name} (shared/{dir}/) depends on `{dep_name}` ({edge}), which \
                             Cargo.lock does not list — rule 24 cannot see what it reaches; \
                             refresh the lock"
                        )),
                    }
                }
                continue;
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
