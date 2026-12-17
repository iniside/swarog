//! The `dep-invariants` stage: dependency facts no compiler or other stage checks.
//!
//! * `Cargo.lock` (every target) holds one `axum` version and no `aws-lc-rs` or
//!   `aws-lc-sys`. A dependency on an axum line other than the workspace's (tonic's
//!   `router` feature follows tonic's own axum line) would add a second axum, and a TLS
//!   feature other than `tls-ring` (`tls-aws-lc`) would pull aws-lc, a second rustls
//!   provider with a C build.
//! * `vendor/lore-wire`'s normal and build dependencies on every target build no C:
//!   no `cc` and no `*-sys` crate other than [`RUST_ONLY_SYS`].

use anyhow::{Context as _, Result};
use std::collections::BTreeSet;

use crate::model::Outcome;
use crate::runner::Context;

const TREE_LABEL: &str = "lore-wire-tree";
/// `--prefix none` prints one `<name> v<version> ...` line per crate, so the name is
/// the first word of each line.
const TREE_ARGS: &[&str] = &[
    "tree",
    "-p",
    "lore-wire",
    "--target",
    "all",
    "-e",
    "normal,build",
    "--locked",
    "--prefix",
    "none",
];
const AWS_LC: &[&str] = &["aws-lc-rs", "aws-lc-sys"];
/// `*-sys` crates that are Rust declarations over a system library and build no C.
/// windows-sys reaches lore-wire through tokio, mio and socket2 on Windows targets; it
/// has no build script and links through windows-link's import libraries.
const RUST_ONLY_SYS: &[&str] = &["windows-sys"];

pub fn run(ctx: &mut Context<'_>) -> Result<Outcome> {
    let lock_path = ctx.root.join("Cargo.lock");
    let lock = std::fs::read_to_string(&lock_path).with_context(|| format!("read {}", lock_path.display()))?;
    let mut findings = lock_findings(&lock);
    findings.extend(lore_wire_tree_findings(ctx)?);
    for finding in &findings {
        eprintln!("verifyctl: dep-invariants: {finding}");
        ctx.note(finding)?;
    }
    Ok(if findings.is_empty() {
        Outcome::Pass
    } else {
        Outcome::Fail
    })
}

/// Runs `cargo tree -p lore-wire` and returns what is wrong with its dependencies,
/// or that the command failed and left them unchecked.
fn lore_wire_tree_findings(ctx: &mut Context<'_>) -> Result<Vec<String>> {
    let outcome = match ctx.cargo(TREE_LABEL, TREE_ARGS) {
        Ok(outcome) => outcome,
        Err(error) => {
            return Ok(vec![format!(
                "cargo tree -p lore-wire could not run, so its dependencies are unchecked: \
                 {error:#}"
            )]);
        }
    };
    let stdout = read_log(ctx, "out")?;
    let stderr = read_log(ctx, "err")?;
    Ok(tree_findings(outcome == Outcome::Pass, &stdout, &stderr))
}

fn read_log(ctx: &Context<'_>, stream: &str) -> Result<String> {
    let log = ctx.stage_log(TREE_LABEL, stream);
    std::fs::read_to_string(&log).with_context(|| format!("read cargo tree output {}", log.display()))
}

/// The `(name, version)` of every `[[package]]` in a `Cargo.lock`.
fn lock_packages(lock: &str) -> Vec<(&str, &str)> {
    let mut packages = Vec::new();
    let mut name = None;
    for line in lock.lines().map(str::trim) {
        if line == "[[package]]" {
            name = None;
        } else if let Some(value) = quoted_value(line, "name") {
            name = Some(value);
        } else if let Some(value) = quoted_value(line, "version") {
            if let Some(name) = name.take() {
                packages.push((name, value));
            }
        }
    }
    packages
}

/// The value of a `key = "value"` line; `None` for any other line.
fn quoted_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?
        .trim()
        .strip_prefix('"')?
        .strip_suffix('"')
}

/// What breaks the lock invariants; empty when it holds them.
fn lock_findings(lock: &str) -> Vec<String> {
    let packages = lock_packages(lock);
    if packages.is_empty() {
        return vec!["Cargo.lock holds no package entry this stage can read".to_owned()];
    }
    let mut findings = Vec::new();
    let axum: BTreeSet<&str> = packages
        .iter()
        .filter(|(name, _)| *name == "axum")
        .map(|(_, version)| *version)
        .collect();
    if axum.len() > 1 {
        findings.push(format!(
            "Cargo.lock holds {} axum versions ({}); the workspace allows one",
            axum.len(),
            axum.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    for (name, version) in &packages {
        if AWS_LC.contains(name) {
            findings.push(format!(
                "Cargo.lock holds {name} {version}; aws-lc must stay out (ring is the one \
                 rustls provider)"
            ));
        }
    }
    findings
}

/// What breaks the lore-wire invariant in `cargo tree --prefix none` output, or that
/// the tree is missing; empty when it holds.
fn tree_findings(passed: bool, stdout: &str, stderr: &str) -> Vec<String> {
    if !passed {
        return vec![format!(
            "cargo tree -p lore-wire failed, so its dependencies are unchecked: {}",
            stderr.trim()
        )];
    }
    let names: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    if names.first() != Some(&"lore-wire") {
        return vec![format!(
            "cargo tree -p lore-wire printed no tree rooted at lore-wire, so its \
             dependencies are unchecked: {}",
            stdout.trim()
        )];
    }
    let native: BTreeSet<&str> = names
        .into_iter()
        .filter(|name| *name == "cc" || (name.ends_with("-sys") && !RUST_ONLY_SYS.contains(name)))
        .collect();
    native
        .into_iter()
        .map(|name| format!("lore-wire depends on {name}, which builds C"))
        .collect()
}

#[cfg(test)]
#[path = "dep_invariants_tests.rs"]
mod dep_invariants_tests;
