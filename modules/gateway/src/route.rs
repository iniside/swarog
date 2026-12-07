//! Route matching and the backend choice: the parsed `{wild}` pattern matcher and the
//! Local/Remote topology rule. `Seg`, `parse_pattern` and the overlap predicate live
//! in `opsapi`, the shared authority `routecheck` also calls.

use std::collections::HashMap;

use opsapi::{LocalInvoker, OpBinding, Operation, PathArgs, Seg};

/// One matchable route: the `Operation`, its HTTP↔wire `OpBinding`, and the parsed
/// path pattern (so matching + wildcard extraction avoid re-parsing per request).
/// `Seg`/parsing/overlap-detection live in `opsapi` — the shared authority also
/// used by `routecheck` (see [`crate::pattern_overlaps`]'s doc).
pub(crate) struct Route {
    pub(crate) op: Operation,
    pub(crate) binding: OpBinding,
    pub(crate) pattern: Vec<Seg>,
}

/// Which backend an op dispatches to. Split out from materialisation (which dials the
/// wire) so the pure selection rule is unit-testable.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BackendKind {
    Local,
    Remote,
}

/// The topology decision: an op with an in-process invoker is Local (zero-hop typed
/// call), else Remote (relayed to the owning peer). Presence of the `LocalInvoker` —
/// contributed only when the provider module runs in THIS process — is the signal.
pub(crate) fn select_kind(invokers: &HashMap<String, LocalInvoker>, method: &str) -> BackendKind {
    if invokers.contains_key(method) {
        BackendKind::Local
    } else {
        BackendKind::Remote
    }
}

/// Derives the provider name from a method: the segment before the first `.` (e.g.
/// `"characters.create"` → `"characters"`), the name the peer edge-serves under.
pub(crate) fn provider_of(method: &str) -> &str {
    match method.split_once('.') {
        Some((p, _)) => p,
        None => method,
    }
}

/// Splits a path into its non-empty segments (`"/characters/42"` → `["characters","42"]`).
pub(crate) fn path_segments(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty()).collect()
}

/// Matches parsed pattern segments against request segments, returning the captured
/// wildcard values. Segment counts must match exactly; a wildcard binds one segment.
pub(crate) fn match_pattern(pattern: &[Seg], parts: &[&str]) -> Option<PathArgs> {
    if pattern.len() != parts.len() {
        return None;
    }
    let mut args = PathArgs::new();
    for (seg, part) in pattern.iter().zip(parts) {
        match seg {
            Seg::Lit(lit) => {
                if lit != part {
                    return None;
                }
            }
            Seg::Wild(name) => {
                args.insert(name.clone(), (*part).to_string());
            }
        }
    }
    Some(args)
}
