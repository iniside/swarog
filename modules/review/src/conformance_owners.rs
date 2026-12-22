//! The probes of the code owners, run as [`crate::conformance`] says.

use reviewapi::{SetOwnerRule, User as _, MAX_RULE_OWNERS};

use crate::conformance::{hex, id, invalid, outcome, user};

fn rule(pattern: String, owners: Vec<String>) -> SetOwnerRule {
    SetOwnerRule { pattern, owners }
}

fn handles(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("Ann#{i:04}")).collect()
}

fn rejected(rules: Vec<SetOwnerRule>) -> bool {
    outcome(
        |svc| async move { svc.set_path_owners(user(), id(), rules, 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_path_owners_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.set_path_owners(user(), hex(len), Vec::new(), 0).await },
        invalid,
    )
}

/// One pattern of `len` bytes.
#[doc(hidden)]
pub fn conformance_path_owners_pattern_rejected(len: usize) -> bool {
    rejected(vec![rule("a".repeat(len), handles(1))])
}

/// One owner with a handle of `len` bytes.
#[doc(hidden)]
pub fn conformance_path_owners_handle_rejected(len: usize) -> bool {
    rejected(vec![rule("a/".into(), vec!["x".repeat(len)])])
}

/// `count` rules of one owner.
#[doc(hidden)]
pub fn conformance_path_owners_rule_count_rejected(count: usize) -> bool {
    rejected((0..count).map(|i| rule(format!("{i}/"), handles(1))).collect())
}

/// One rule of `count` owners.
#[doc(hidden)]
pub fn conformance_path_owners_owner_count_rejected(count: usize) -> bool {
    rejected(vec![rule("a/".into(), handles(count))])
}

/// `count` different owners, as many as a rule may have in each.
#[doc(hidden)]
pub fn conformance_path_owners_different_count_rejected(count: usize) -> bool {
    let owners = handles(count);
    let rules = owners.chunks(MAX_RULE_OWNERS).enumerate();
    rejected(rules.map(|(i, of)| rule(format!("{i}/"), of.to_vec())).collect())
}

#[doc(hidden)]
pub fn conformance_ask_owners_merge_request_id_rejected(len: usize) -> bool {
    outcome(|svc| async move { svc.ask_owners(user(), hex(len)).await }, invalid)
}
