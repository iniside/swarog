//! Ties `cmd/server`'s Cargo features (the module profiles) to the module list
//! `modules()` returns and to each module's `requires()`. The `[features]` section of
//! `cmd/server/Cargo.toml` is also read line by line by `scripts/lib/modules.sh`, so
//! the parser here rejects every line outside that format.
//!
//! Default build (`profile-full`): no orphan feature or module, every module feature
//! pulls in the non-base modules its `requires()` names, every profile filtered from the
//! full list passes `app::validate_requires`, and the `# base:` line equals the ungated
//! entries of `lib.rs`. Under `--no-default-features [--features <set>]`: `modules()`
//! returns exactly base plus the module features that build enabled (the cfg gating).

use std::collections::{BTreeMap, BTreeSet};

use lifecycle::{Module, ProcessWiring};

const CARGO_TOML: &str = include_str!("../Cargo.toml");

/// Module features whose module `main.rs` pushes itself instead of `modules()` (the
/// demo SPA, kept out of the lib; see the lib header).
const MAIN_ONLY: &[&str] = &["webui", "shop"];

/// Every feature of `cmd/server` with whether this build enabled it. `cfg!` needs a
/// literal per feature; `feature_states_cover_every_feature` fails when a feature is
/// added to `Cargo.toml` without a line here.
macro_rules! feature_states {
    ($($f:tt),* $(,)?) => { vec![$(($f, cfg!(feature = $f))),*] };
}

fn feature_states() -> Vec<(&'static str, bool)> {
    feature_states![
        "default",
        "profile-full",
        "profile-lorehub",
        "profile-game",
        "profile-shop",
        "config",
        "characters",
        "inventory",
        "audit",
        "rating",
        "match",
        "leaderboard",
        "wallet",
        "notifications",
        "mail",
        "friends",
        "groups",
        "storage",
        "party",
        "lorehub",
        "review",
        "tracker",
        "store",
        "shipping",
        "opinions",
        "wishes",
        "companies",
        "payments",
        "subscriptions",
        "loyalty",
        "giftcards",
        "erp",
        "webhooks",
        "webui",
        "shop",
    ]
}

struct Manifest {
    base: BTreeSet<String>,
    features: BTreeMap<String, Vec<String>>,
}

impl Manifest {
    fn parse() -> Self {
        let base_lines: Vec<&str> = CARGO_TOML.lines().filter_map(|l| l.strip_prefix("# base:")).collect();
        assert_eq!(base_lines.len(), 1, "Cargo.toml needs exactly one `# base:` line");
        let base: BTreeSet<String> = base_lines[0].split(',').map(|s| s.trim().to_string()).collect();
        assert!(
            base.iter().all(|n| is_name(n)),
            "malformed `# base:` line: {:?}",
            base_lines[0]
        );

        let mut features = BTreeMap::new();
        let mut in_section = false;
        let mut seen_section = false;
        let mut desc_above = false;
        for line in CARGO_TOML.lines() {
            if line.starts_with('[') {
                in_section = line == "[features]";
                seen_section |= in_section;
                continue;
            }
            if !in_section {
                continue;
            }
            if line.is_empty() {
                assert!(!desc_above, "a `# desc:` line must sit directly above its profile");
                continue;
            }
            if let Some(desc) = line.strip_prefix("# desc: ") {
                assert!(
                    !desc_above && !desc.trim().is_empty(),
                    "malformed `# desc:` line: {line:?}"
                );
                desc_above = true;
                continue;
            }
            let (name, items) = parse_feature_line(line);
            assert_eq!(
                desc_above,
                name.starts_with("profile-"),
                "{name}: a `# desc:` line sits directly above every `profile-*` feature and nowhere else"
            );
            desc_above = false;
            assert!(
                features.insert(name.clone(), items).is_none(),
                "feature {name} declared twice"
            );
        }
        assert!(seen_section, "Cargo.toml has no [features] section");
        assert!(!desc_above, "a `# desc:` line ends the [features] section");
        Manifest { base, features }
    }

    /// Features that enable a module crate (`dep:`), profiles excluded.
    fn module_features(&self) -> BTreeSet<String> {
        self.features
            .iter()
            .filter(|(_, items)| items.iter().any(|i| i.starts_with("dep:")))
            .map(|(n, _)| n.clone())
            .collect()
    }

    fn profiles(&self) -> BTreeSet<String> {
        self.features
            .keys()
            .filter(|n| n.starts_with("profile-"))
            .cloned()
            .collect()
    }

    /// Every feature `roots` enables, transitively (the `dep:` entries dropped).
    fn closure<'a>(&self, roots: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut todo: Vec<String> = roots.into_iter().map(str::to_string).collect();
        while let Some(f) = todo.pop() {
            let items = self.features.get(&f).unwrap_or_else(|| panic!("unknown feature {f}"));
            if out.insert(f) {
                todo.extend(items.iter().filter(|i| !i.starts_with("dep:")).cloned());
            }
        }
        out
    }

    /// Names `modules()` must return when `enabled` are the build's features.
    fn hosted<'a>(&self, enabled: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
        let modules = self.module_features();
        let mut out = self.base.clone();
        out.extend(
            self.closure(enabled)
                .into_iter()
                .filter(|f| modules.contains(f) && !MAIN_ONLY.contains(&f.as_str())),
        );
        out
    }
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// `name = ["a", "b"]` on one line; anything else panics.
fn parse_feature_line(line: &str) -> (String, Vec<String>) {
    let bad = || -> ! { panic!("[features] line outside the one-line format: {line:?}") };
    let Some((name, list)) = line.split_once(" = ") else {
        bad()
    };
    let Some(inner) = list.strip_prefix('[').and_then(|l| l.strip_suffix(']')) else {
        bad()
    };
    if !is_name(name) {
        bad();
    }
    let mut items = Vec::new();
    if !inner.is_empty() {
        for item in inner.split(", ") {
            let Some(v) = item.strip_prefix('"').and_then(|i| i.strip_suffix('"')) else {
                bad()
            };
            let bare = v.strip_prefix("dep:").unwrap_or(v);
            if !is_name(bare) {
                bad();
            }
            items.push(v.to_string());
        }
    }
    (name.to_string(), items)
}

fn hosted_modules() -> Vec<Box<dyn Module>> {
    crate::modules(&ProcessWiring::new(), None, None)
}

fn names(mods: &[Box<dyn Module>]) -> Vec<String> {
    mods.iter().map(|m| m.name().to_string()).collect()
}

/// The `[features]` format, `default`, the profile set and the `cfg!` list.
#[test]
fn manifest_format_and_feature_states_cover_every_feature() {
    let m = Manifest::parse();
    assert_eq!(
        m.features["default"],
        vec!["profile-full".to_string()],
        "default must stay profile-full"
    );
    let full = m.closure(["profile-full"]);
    for f in m.module_features() {
        assert!(
            !f.starts_with("profile-"),
            "{f}: a profile names modules, it enables no crate"
        );
        assert!(
            full.contains(&f),
            "profile-full must enable every module feature; {f} is missing"
        );
        assert!(!m.base.contains(&f), "{f} is both base and a feature");
    }
    for f in m.features.keys().filter(|f| *f != "default") {
        assert!(
            f.starts_with("profile-") || m.module_features().contains(f),
            "{f}: a feature is either a profile-* or a module feature"
        );
    }
    assert!(m.profiles().contains("profile-full"), "profile-full is declared");
    for p in m.profiles() {
        for item in &m.features[&p] {
            assert!(
                m.module_features().contains(item),
                "{p}: {item} is not a module feature"
            );
        }
    }
    let listed: BTreeSet<String> = feature_states().iter().map(|(f, _)| f.to_string()).collect();
    let declared: BTreeSet<String> = m.features.keys().cloned().collect();
    assert_eq!(
        listed, declared,
        "feature_states! must list every feature of cmd/server/Cargo.toml"
    );
}

/// Test 1: no orphan in either direction between `modules()` and the features, and the
/// `# base:` line equals the ungated entries of `lib.rs`, matched in source order.
#[cfg(feature = "profile-full")]
#[test]
fn every_module_is_base_or_its_own_feature_and_base_is_the_ungated_entries() {
    let m = Manifest::parse();
    let mods = names(&hosted_modules());
    let unique: BTreeSet<String> = mods.iter().cloned().collect();
    assert_eq!(unique.len(), mods.len(), "modules() returns a name twice: {mods:?}");
    let gated: BTreeSet<String> = m
        .module_features()
        .into_iter()
        .filter(|f| !MAIN_ONLY.contains(&f.as_str()))
        .collect();
    let mut expected = m.base.clone();
    expected.extend(gated.iter().cloned());
    assert_eq!(unique, expected, "modules() (full build) != base + module features");

    // lib.rs entries in source order: Some(feature) when gated, None when ungated.
    let lib = include_str!("lib.rs");
    let body = lib.split_once("    vec![\n").expect("modules() builds one vec![").1;
    let body = body.split_once("\n    ]\n").expect("vec![ closes").0;
    let mut entries = Vec::new();
    let mut gate: Option<String> = None;
    for line in body.lines().map(str::trim) {
        if let Some(f) = line
            .strip_prefix("#[cfg(feature = \"")
            .and_then(|l| l.strip_suffix("\")]"))
        {
            assert!(gate.replace(f.to_string()).is_none(), "two cfg lines on one entry");
        } else if line.starts_with("Box::new(") {
            entries.push(gate.take());
        } else {
            assert!(
                line.is_empty() || line.starts_with("//"),
                "unexpected line in modules()' vec!: {line:?}"
            );
        }
    }
    assert_eq!(entries.len(), mods.len(), "lib.rs entries vs modules() length");
    let mut ungated = BTreeSet::new();
    for (entry, name) in entries.iter().zip(&mods) {
        match entry {
            Some(f) => assert_eq!(f, name, "the entry hosting {name} is gated by feature {f}"),
            None => {
                ungated.insert(name.clone());
            }
        }
    }
    assert_eq!(ungated, m.base, "`# base:` line != the ungated modules() entries");
}

/// Test 2: a module feature enables every non-base module its `requires()` names.
#[cfg(feature = "profile-full")]
#[test]
fn module_feature_closure_covers_requires() {
    let m = Manifest::parse();
    let mods = hosted_modules();
    for f in m.module_features().iter().filter(|f| !MAIN_ONLY.contains(&f.as_str())) {
        let module = mods
            .iter()
            .find(|x| x.name() == f.as_str())
            .unwrap_or_else(|| panic!("no module named {f}"));
        let closure = m.closure([f.as_str()]);
        for dep in module.requires() {
            assert!(
                m.base.contains(&dep) || closure.contains(&dep),
                "feature {f} must enable {dep:?}: module {f} requires it and it is not base"
            );
        }
    }
}

/// Test 3: every profile, as the subset of the full list it selects, boots past
/// `app::validate_requires`.
#[cfg(feature = "profile-full")]
#[test]
fn every_profile_satisfies_requires() {
    let m = Manifest::parse();
    for p in m.profiles() {
        let hosted = m.hosted([p.as_str()]);
        let subset: Vec<Box<dyn Module>> = hosted_modules()
            .into_iter()
            .filter(|x| hosted.contains(x.name()))
            .collect();
        assert_eq!(
            names(&subset).len(),
            hosted.len(),
            "{p}: a selected module is not in modules()"
        );
        if let Err(e) = app::validate_requires(&subset) {
            panic!("{p}: {e:#}");
        }
    }
}

/// Test 5: the cfg gating itself. Built with `--no-default-features [--features <set>]`,
/// `modules()` hosts exactly base plus the module features this build enabled.
#[cfg(not(feature = "profile-full"))]
#[test]
fn modules_follow_the_enabled_features() {
    let m = Manifest::parse();
    let enabled: Vec<&str> = feature_states()
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(f, _)| f)
        .collect();
    let closure = m.closure(enabled.iter().copied());
    let on: BTreeSet<String> = enabled.iter().map(|f| f.to_string()).collect();
    assert_eq!(
        closure, on,
        "Cargo's enabled features != the Cargo.toml closure of them"
    );
    let mods = hosted_modules();
    let got: BTreeSet<String> = names(&mods).into_iter().collect();
    assert_eq!(got.len(), mods.len(), "modules() returns a name twice");
    assert_eq!(got, m.hosted(enabled.iter().copied()), "features enabled: {enabled:?}");
    if let Err(e) = app::validate_requires(&mods) {
        panic!("features {enabled:?}: {e:#}");
    }
}
