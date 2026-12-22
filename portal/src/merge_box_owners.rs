//! What the merge box says of the code owners (`MergeRequestView::code_owners`): its rows, what is awaited and
//! whether the author may ask the owners. An older gateway answers no state and nothing here draws.

use serde::Serialize;

use crate::gateway::review::{CodeOwnersGate, OwnersAsked, TouchedRule, TouchedRuleOwner};
use crate::merge_request_pages::named;
use crate::source_branch::{mono, plain, Notice, Segment};

const AWAITED_FOOT: &str = "An owner's approval at this revision meets a rule.";
const READING_FOOT: &str = "Reload in a moment.";
const UNREADABLE_FOOT: &str = "It is tried again with a growing pause. If it keeps failing, a repository admin can \
change or empty the code owners list in Settings. The author's override, where allowed, passes this too.";
const UNMEETABLE_FOOT: &str =
    "A repository admin changes the owners or removes the rule. Asking for a review cannot help.";

/// One owner beside a rule that waits.
#[derive(Serialize)]
struct Chip {
    handle: String,
    /// Already a reviewer of the merge request.
    asked: bool,
    /// Said to have lost the right to review; a right that was not read is not this.
    lost: bool,
}

/// One line of the box: `lead`, the rule's `pattern` when it names one, `tail`.
#[derive(Serialize)]
struct Row {
    class: &'static str,
    lead: &'static str,
    pattern: String,
    tail: String,
    owners: Vec<Chip>,
}

#[derive(Default, Serialize)]
pub(crate) struct Owners {
    rows: Vec<Row>,
    /// The `blocked` head's sentence while only code owners hold the review; empty otherwise.
    detail: Vec<Segment>,
    /// The head's icon class while `detail` is set.
    #[serde(skip)]
    icon: &'static str,
    /// The `ready` head's sentence while the code owners are lifted; empty otherwise.
    ready_detail: String,
    foot: &'static str,
    /// Some owner of a waiting rule may be asked and is not a reviewer yet.
    #[serde(skip)]
    askable: bool,
    /// The page offers "Ask the owners for a review".
    ask: bool,
}

fn row(class: &'static str, lead: &'static str, pattern: &str, tail: impl Into<String>) -> Row {
    Row {
        class,
        lead,
        pattern: pattern.to_string(),
        tail: tail.into(),
        owners: Vec::new(),
    }
}

fn may_be_asked(owner: &TouchedRuleOwner) -> bool {
    !owner.reviewer && !owner.author && owner.may_review != Some(false)
}

fn chips(rule: &TouchedRule) -> Vec<Chip> {
    let owners = rule.owners.iter();
    owners
        .map(|owner| Chip {
            handle: named(&owner.handle),
            asked: owner.reviewer,
            lost: owner.may_review == Some(false),
        })
        .collect()
}

fn met(rule: &TouchedRule) -> Row {
    let tail = if rule.owners.iter().any(|owner| owner.author) {
        ": the author is an owner".to_string()
    } else {
        let approved: Vec<String> = (rule.owners.iter())
            .filter(|owner| owner.approved)
            .map(|owner| named(&owner.handle))
            .collect();
        format!(": approved by {}", approved.join(", "))
    };
    row("ok", "", &rule.pattern, tail)
}

/// The row of a rule that is not met while the code owners are lifted for `lifted`.
fn not_awaited(rule: &TouchedRule, lifted: &str) -> Row {
    let tail = match lifted {
        "round_limit" => ": round limit reached",
        "override" => " not awaited: overridden",
        "review_not_required" => " not awaited: review is not required",
        _ => " not awaited",
    };
    row("ok", "Code owners of ", &rule.pattern, tail)
}

fn waiting(rule: &TouchedRule) -> Row {
    Row {
        owners: chips(rule),
        ..row("warn", "Waiting for an owner of ", &rule.pattern, "")
    }
}

fn unmeetable(rule: &TouchedRule) -> Row {
    if rule.owners.is_empty() {
        return row("err", "", &rule.pattern, ": no owner is left");
    }
    Row {
        owners: chips(rule),
        ..row(
            "err",
            "",
            &rule.pattern,
            ": none of its owners may review this repository",
        )
    }
}

/// "a", "a and b", "a, b and c", each pattern in mono.
fn patterns(of: &[&TouchedRule]) -> Vec<Segment> {
    let mut text = Vec::new();
    for (at, rule) in of.iter().enumerate() {
        if at > 0 {
            text.push(plain(if at + 1 == of.len() { " and " } else { ", " }));
        }
        text.push(mono(rule.pattern.clone()));
    }
    text
}

/// The head's sentence and icon while the code owners are awaited.
fn awaited(view: &CodeOwnersGate) -> (Vec<Segment>, &'static str) {
    let in_state = |state: &str| -> Vec<&TouchedRule> { view.rules.iter().filter(|r| r.state == state).collect() };
    match view.state.as_str() {
        "reading" => return (vec![plain("The changed files are still being read.")], "muted"),
        "unreadable" => {
            let text = "The changed files could not be read, so the code owners are not known.";
            return (vec![plain(text)], "warn");
        }
        _ => {}
    }
    let stuck = in_state("unmeetable");
    if !stuck.is_empty() {
        let noun = if stuck.len() == 1 { "rule" } else { "rules" };
        let mut text = vec![plain(format!("Nobody can meet the {noun} for "))];
        text.extend(patterns(&stuck));
        text.push(plain(". An admin has to change the code owners list in Settings."));
        return (text, "err");
    }
    let text = match in_state("waiting").as_slice() {
        // A public answer names no rule.
        [] => vec![plain("Waiting for code owners.")],
        [one] => vec![plain("Waiting for an owner of "), mono(one.pattern.clone()), plain(".")],
        more => vec![plain(format!("Waiting for the code owners of {} rules.", more.len()))],
    };
    (text, "warn")
}

/// "a", "a and b", "a, b and c".
fn listed(names: &[String]) -> String {
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The banner over the answer of `review.askOwners`; `awaited` is read after it, since two empty lists do not say
/// whether the merge still waits.
pub(crate) fn asked_notice(answer: &OwnersAsked, awaited: bool) -> Notice {
    if answer.asked.is_empty() && answer.not_asked.is_empty() {
        let text = if awaited {
            "Nobody was asked: there is no owner to ask, and the merge still waits for the code owners."
        } else {
            "Nobody was asked: the merge no longer waits for code owners."
        };
        return Notice::new("info", text);
    }
    let asked: Vec<String> = answer.asked.iter().map(|handle| named(handle)).collect();
    let mut text = if asked.is_empty() {
        "Nobody was asked for a review.".to_string()
    } else {
        format!("Asked {} for a review.", listed(&asked))
    };
    let mut left_out = Vec::new();
    for (reason, why) in [
        ("no_right", ", who may no longer review this repository"),
        ("right_unread", ", whose right to review could not be read just now"),
        ("full", ", because a merge request holds at most 16 reviewers"),
        ("reviewer", ", already a reviewer"),
    ] {
        let names: Vec<String> = (answer.not_asked.iter())
            .filter(|owner| owner.reason == reason)
            .map(|owner| named(&owner.handle))
            .collect();
        if !names.is_empty() {
            left_out.push(format!("{}{why}", listed(&names)));
        }
    }
    if !left_out.is_empty() {
        text.push_str(&format!(" Not asked: {}.", left_out.join("; ")));
    }
    Notice::new("info", text)
}

impl Owners {
    /// The box of `view`; `only` when no missing approval holds the review beside the code owners.
    pub(crate) fn of(view: &CodeOwnersGate, only: bool) -> Owners {
        let mut owners = Owners::default();
        let lifted = view.lifted.as_str();
        match view.state.as_str() {
            "reading" | "unreadable" if !lifted.is_empty() => {
                let why = match lifted {
                    "override" => "Code owners not awaited: overridden",
                    "round_limit" => "Code owners not awaited: round limit reached",
                    _ => "Code owners not awaited: review is not required",
                };
                owners.rows.push(row("ok", why, "", ""));
            }
            "reading" => {
                let text = "Code owners: the changed files are still being read";
                owners.rows.push(row("muted", text, "", ""));
                owners.foot = READING_FOOT;
            }
            "unreadable" => {
                let text = "Code owners: reading the changed files failed";
                owners.rows.push(row("warn", text, "", ""));
                owners.foot = UNREADABLE_FOOT;
            }
            "known" => {
                for rule in &view.rules {
                    owners.rows.push(match rule.state.as_str() {
                        "met" => met(rule),
                        _ if !lifted.is_empty() => not_awaited(rule, lifted),
                        "unmeetable" => unmeetable(rule),
                        _ => waiting(rule),
                    });
                }
                if view.rules.is_empty() && view.awaited {
                    owners.rows.push(row("warn", "Code owners are awaited", "", ""));
                }
                if lifted.is_empty() {
                    let is = |state: &str| view.rules.iter().any(|r| r.state == state);
                    if is("waiting") {
                        owners.foot = AWAITED_FOOT;
                        owners.askable = (view.rules.iter())
                            .filter(|r| r.state == "waiting")
                            .any(|r| r.owners.iter().any(may_be_asked));
                    } else if is("unmeetable") {
                        owners.foot = UNMEETABLE_FOOT;
                    }
                }
            }
            _ => {}
        }
        if view.awaited && only {
            (owners.detail, owners.icon) = awaited(view);
        }
        owners
    }

    pub(crate) fn shown(&self) -> bool {
        !self.rows.is_empty()
    }

    pub(crate) fn icon(&self) -> Option<&'static str> {
        (!self.detail.is_empty()).then_some(self.icon)
    }

    /// Sets the `ready` head's sentence for code owners lifted by the override (`reason`) or the round limit.
    pub(crate) fn lifted(&mut self, lifted: &str, reason: Option<&str>) {
        self.ready_detail = match (lifted, reason) {
            ("override", Some(reason)) => format!(
                "The author's override lifts the review, code owners included: {}.",
                reason.trim_end_matches('.')
            ),
            ("round_limit", _) => "The round limit is reached, so the merge no longer waits for code owners. \
                                   Changes requested still block."
                .to_string(),
            _ => return,
        };
    }

    /// Keeps what the page's viewer is shown: a visitor or public reader gets no foot, only the author the button.
    pub(crate) fn seen_by(&mut self, signed_in: bool, author: bool) {
        if !signed_in {
            self.foot = "";
        }
        self.ask = author && self.askable;
    }
}
