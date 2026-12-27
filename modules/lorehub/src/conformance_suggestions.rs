//! The probe of `lorehubapi::Changes::build_suggestion`, on a `LorehubMerges` with nothing wired.

use lorehubapi::{BuildSuggestion, Changes as _};

use super::{hex, id, invalid, revision};
use crate::merges::LorehubMerges;

/// Whether `build_suggestion` refuses `field` at `len` bytes, every other one valid.
#[doc(hidden)]
pub fn conformance_build_suggestion_rejected(field: &str, len: usize) -> bool {
    let mut suggestion = BuildSuggestion {
        repository: id(),
        person: hex(1),
        token: hex(1),
        branch: id(),
        head: revision(),
        path: hex(1),
        seen: revision(),
        line: 1,
        lines: vec![hex(1)],
        message: hex(1),
    };
    *match field {
        "repository" => &mut suggestion.repository,
        "person" => &mut suggestion.person,
        "token" => &mut suggestion.token,
        "branch" => &mut suggestion.branch,
        "head" => &mut suggestion.head,
        "path" => &mut suggestion.path,
        "seen" => &mut suggestion.seen,
        "message" => &mut suggestion.message,
        other => panic!("BuildSuggestion has no field {other}"),
    } = hex(len);
    invalid(async { LorehubMerges::default().build_suggestion(suggestion).await })
}
