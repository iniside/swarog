//! The self-checks of `contract-golden`: each hand list of the parent module is held
//! against the source it copies (the `#[rpc]` traits on disk, the defined topics, the
//! events crates' `Option` payload fields).

use std::collections::{BTreeMap, BTreeSet};

use super::{event_samples, event_samples_by_crate, flatten_shape};
use crate::workspace_root;

/// How an `Option` payload field looks on the wire when it is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoneShape {
    Null,
    /// `skip_serializing_if = "Option::is_none"`: the key is left out.
    Omitted,
}

/// Text-scan tripwire input (a comment-filtered line scan, NO lexer): every field
/// declared `pub <name>: Option<` on one line. Its tolerance: a `//`-leading line is
/// skipped (so `Option<` in a doc comment is not a phantom hit), and a multi-line
/// field declaration or a `#[serde(rename)]`d Option field (whose sample key would
/// differ from the Rust name) is out of scope — neither exists in any events crate
/// today, and introducing one lands here as a loud false-fail to resolve consciously,
/// not a silent pass. The `skip_serializing_if` attribute is read only from a one-line
/// `#[...]` above the field, and a name declared both with and without it counts as
/// `Null`: both fall to the stricter demand.
pub(super) fn scan_option_fields(text: &str) -> BTreeMap<String, NoneShape> {
    let mut out = BTreeMap::new();
    let mut shape = NoneShape::Null;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        if t.starts_with("#[") {
            if t.contains("skip_serializing_if = \"Option::is_none\"") {
                shape = NoneShape::Omitted;
            }
            continue;
        }
        let shape = std::mem::replace(&mut shape, NoneShape::Null);
        let Some(rest) = t.strip_prefix("pub ") else { continue };
        let Some((name, ty)) = rest.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if ty.trim_start().starts_with("Option<")
            && !name.is_empty()
            && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            out.entry(name.to_string())
                .and_modify(|seen| {
                    if shape == NoneShape::Null {
                        *seen = NoneShape::Null;
                    }
                })
                .or_insert(shape);
        }
    }
    out
}

/// Whether `filled` carries `field` with a value where `empty` has the same object
/// without that key. Arrays compare their first element, as `flatten_shape` does.
fn shows_omission(field: &str, filled: &serde_json::Value, empty: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (filled, empty) {
        (Value::Object(f), Value::Object(e)) => {
            (f.get(field).is_some_and(|v| !v.is_null()) && !e.contains_key(field))
                || f.iter()
                    .any(|(k, v)| e.get(k).is_some_and(|other| shows_omission(field, v, other)))
        }
        (Value::Array(f), Value::Array(e)) => match (f.first(), e.first()) {
            (Some(f), Some(e)) => shows_omission(field, f, e),
            _ => false,
        },
        _ => false,
    }
}

/// The pure core of the Option-None tripwire: for one crate's scanned Option fields,
/// require a sample of each one's `None` case. A `Null` field needs a `…<field>:null`
/// leaf; an `Omitted` one needs two samples of the same event, one with the field filled
/// and one without its key. Returns per-field gap messages.
pub(super) fn option_none_gaps(
    source: &str,
    option_fields: &BTreeMap<String, NoneShape>,
    samples: &[(&'static str, u32, serde_json::Value)],
) -> Vec<String> {
    let mut leaves = BTreeSet::new();
    for (_, _, v) in samples {
        flatten_shape("payload", v, &mut leaves);
    }
    option_fields
        .iter()
        .filter(|(f, shape)| match shape {
            NoneShape::Null => {
                let needle = format!(".{f}:null");
                !leaves.iter().any(|l| l.ends_with(&needle))
            }
            NoneShape::Omitted => !samples.iter().any(|(topic, version, filled)| {
                samples
                    .iter()
                    .any(|(t, v, empty)| (t, v) == (topic, version) && shows_omission(f, filled, empty))
            }),
        })
        .map(|(f, shape)| match shape {
            NoneShape::Null => format!(
                "events source {source} field `{f}` is Option but no golden \
                 sample covers its None case -- add a None-populated sample to that \
                 crate's golden_samples()"
            ),
            NoneShape::Omitted => format!(
                "events source {source} field `{f}` is an Option left out when None but no \
                 event has both a golden sample with it filled and one without it -- add the \
                 missing one to that crate's golden_samples()"
            ),
        })
        .collect()
}

/// Gate-path enforcement of the Option-None convention (Step 5b follow-up): the
/// convention was previously prose-only, so the NEXT Option field added to any events
/// crate would silently reopen the Option→T blindness. This scans every
/// `api/*/events/src/lib.rs` and `core/controlplane/src/events.rs` for
/// `pub <name>: Option<` fields and fails the run with a per-field fix unless that
/// crate's samples show the field's `None` case. A crate with Option fields that is
/// missing from [`event_samples_by_crate`] is itself a finding.
pub(super) fn self_check_option_none_samples() -> anyhow::Result<()> {
    let by_crate: BTreeMap<&str, Vec<(&'static str, u32, serde_json::Value)>> =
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

/// Didn't-forget check (house rule: hand-maintained lists self-verify): every
/// `(topic, version)` in `defined_topics()` MUST have at least one `golden_samples()`
/// entry, and every sample must map to a defined topic. A new durable event with no
/// populated sample would otherwise ship its wire shape unpinned — the exact blind gate
/// this step closes.
pub(super) fn self_check_event_samples() -> anyhow::Result<()> {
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
pub(super) fn event_sample_drift(defined: &BTreeSet<(String, u32)>, sampled: &BTreeSet<(String, u32)>) -> Vec<String> {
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
pub(super) fn self_check_rpc_list(listed: &[&'static str]) -> anyhow::Result<()> {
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
