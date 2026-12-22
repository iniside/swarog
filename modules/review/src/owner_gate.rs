//! What the code owners add to the merge gate: which rules the changed files touch, which of those are met, and
//! what is said of the rest.

use std::collections::HashMap;

use reviewapi::{
    CodeOwnersGate, MergeRequest, Reviewer, TouchedRule, TouchedRuleOwner, OWNERS_KNOWN, OWNERS_READING,
    OWNERS_UNREADABLE, REVIEWER_APPROVED, RULE_MET, RULE_UNMEETABLE, RULE_WAITING, STATE_OPEN,
};

use crate::rules::user_label;
use crate::store_owner_reads::{OwnersTouched, RuleTouch, TouchState};
use crate::store_path_owners::{StoredOwners, StoredRule};

/// Whether a user may review the repository, by user id; `None` when it could not be read. A user it does not name
/// was not asked about.
pub(crate) type Rights = HashMap<String, Option<bool>>;

const STILL_READ: &str = "the changed files are still being read, so the code owners are not known yet";
const READ_FAILED: &str = "the changed files could not be read, so the code owners are not known: it is tried again, \
                           and if it keeps failing an admin can change or empty the code owners list";
const OWNERS_AWAITED: &str = "waiting for code owners";

/// A touched rule and whether an owner met it.
pub(crate) struct RuleGate<'a> {
    pub(crate) rule: &'a StoredRule,
    touch: &'a RuleTouch,
    pub(crate) met: bool,
}

/// What one merge request has to do with the code owners.
pub(crate) enum OwnersAnswer<'a> {
    /// The repository has no rules, or the merge request is not open.
    Nothing,
    /// There is no answer for this source head and list.
    Reading,
    Unreadable,
    /// The rules that match a changed path.
    Touched(Vec<RuleGate<'a>>),
}

fn same_user(one: &str, other: &str) -> bool {
    one.eq_ignore_ascii_case(other)
}

fn approved(reviewer: &Reviewer) -> bool {
    reviewer.current && reviewer.state == REVIEWER_APPROVED
}

impl<'a> OwnersAnswer<'a> {
    /// `counting` are the reviewers who may review now. An answer about another source head than
    /// `merge_request` has, or another revision than `owners`, is none.
    pub(crate) fn of(
        merge_request: &MergeRequest,
        owners: &'a StoredOwners,
        touched: Option<&'a OwnersTouched>,
        counting: &[Reviewer],
    ) -> OwnersAnswer<'a> {
        if merge_request.state != STATE_OPEN || owners.rules.is_empty() {
            return OwnersAnswer::Nothing;
        }
        let current = touched
            .filter(|t| t.source_head == merge_request.source_head && t.revision == owners.revision)
            .map(|t| &t.state);
        let touches = match current {
            Some(TouchState::Known(touches)) if touches.len() == owners.rules.len() => touches,
            Some(TouchState::Failed) => return OwnersAnswer::Unreadable,
            _ => return OwnersAnswer::Reading,
        };
        let gates = owners.rules.iter().zip(touches).filter(|(_, touch)| touch.count > 0);
        OwnersAnswer::Touched(
            gates
                .map(|(rule, touch)| RuleGate {
                    rule,
                    touch,
                    met: rule.owners.iter().any(|owner| {
                        same_user(&owner.user_id, &merge_request.author_id)
                            || counting
                                .iter()
                                .any(|r| approved(r) && same_user(&r.user_id, &owner.user_id))
                    }),
                })
                .collect(),
        )
    }

    pub(crate) fn touched(&self) -> &[RuleGate<'a>] {
        match self {
            OwnersAnswer::Touched(rules) => rules,
            _ => &[],
        }
    }

    pub(crate) fn unmet(&self) -> impl Iterator<Item = &'a StoredRule> + '_ {
        self.touched().iter().filter(|gate| !gate.met).map(|gate| gate.rule)
    }

    /// One sentence for each thing the merge waits for; with `rights` `None` they name no rule and no owner.
    pub(crate) fn blockers(&self, rights: Option<&Rights>) -> Vec<String> {
        match (self, rights) {
            (OwnersAnswer::Nothing, _) => Vec::new(),
            (OwnersAnswer::Reading, _) => vec![STILL_READ.to_string()],
            (OwnersAnswer::Unreadable, _) => vec![READ_FAILED.to_string()],
            (_, None) => {
                let waits = self.unmet().next().is_some();
                waits.then(|| OWNERS_AWAITED.to_string()).into_iter().collect()
            }
            (_, Some(rights)) => self.unmet().map(|rule| waits_for(rule, rights)).collect(),
        }
    }

    /// The view's form. `reviewers` are all of them, `counting` those who may review now.
    pub(crate) fn view(
        &self,
        merge_request: &MergeRequest,
        (reviewers, counting): (&[Reviewer], &[Reviewer]),
        rights: &Rights,
        (awaited, lifted): (bool, &str),
    ) -> CodeOwnersGate {
        let state = match self {
            OwnersAnswer::Nothing => return CodeOwnersGate::default(),
            OwnersAnswer::Reading => OWNERS_READING,
            OwnersAnswer::Unreadable => OWNERS_UNREADABLE,
            OwnersAnswer::Touched(_) => OWNERS_KNOWN,
        };
        let rules = self.touched().iter().map(|gate| TouchedRule {
            pattern: gate.rule.pattern.clone(),
            state: match gate.met {
                true => RULE_MET,
                false if unmeetable(gate.rule, rights) => RULE_UNMEETABLE,
                false => RULE_WAITING,
            }
            .to_string(),
            count: gate.touch.count,
            example: gate.touch.example.clone().unwrap_or_default(),
            owners: gate
                .rule
                .owners
                .iter()
                .map(|owner| {
                    let is = |r: &&Reviewer| same_user(&r.user_id, &owner.user_id);
                    let right = rights.get(&owner.user_id).copied();
                    TouchedRuleOwner {
                        handle: owner.handle.clone(),
                        author: same_user(&owner.user_id, &merge_request.author_id),
                        reviewer: reviewers.iter().any(|r| is(&r)),
                        approved: counting.iter().any(|r| is(&r) && approved(r)),
                        may_review: right.flatten(),
                        right_unread: right == Some(None),
                    }
                })
                .collect(),
        });
        CodeOwnersGate {
            state: state.to_string(),
            awaited,
            lifted: lifted.to_string(),
            rules: rules.collect(),
        }
    }
}

/// Whether no owner of `rule` is left who may review. An owner whose right is not known may.
fn unmeetable(rule: &StoredRule, rights: &Rights) -> bool {
    rule.owners
        .iter()
        .all(|owner| rights.get(&owner.user_id) == Some(&Some(false)))
}

fn waits_for(rule: &StoredRule, rights: &Rights) -> String {
    let pattern = &rule.pattern;
    if unmeetable(rule, rights) {
        return format!(
            "nobody can meet the code owner rule for {pattern}: an admin has to change the code owners list"
        );
    }
    let owners = rule.owners.iter();
    let able = owners.filter(|owner| rights.get(&owner.user_id) != Some(&Some(false)));
    let able: Vec<&str> = able.map(|owner| user_label(&owner.handle)).collect();
    format!(
        "waiting for a code owner of {pattern} to approve the current head: {}",
        able.join(", ")
    )
}
