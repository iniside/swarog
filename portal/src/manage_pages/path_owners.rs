//! The Settings tab's Code owners panel over the list `review.rules` answers, and its save (`review.setPathOwners`),
//! which sends the whole list the form holds. A save refused because the list changed keeps what was typed and shows
//! the stored list beside it.

use std::collections::HashSet;

use axum::body::Bytes;

use super::*;
use crate::gateway::review::{PathOwners, RuleOwner, SetOwnerRule};
use crate::webhooks_pages::Fields;

/// `reviewapi::MAX_OWNER_RULES`.
const MAX_RULES: usize = 50;
/// The prefix of a rule's pattern field, before its number.
const PATTERN: &str = "pattern-";
/// The prefix of a rule's owners field, before its number.
const OWNERS: &str = "owners-";

const UNAVAILABLE: &str = "Code owners are unavailable right now. Try again later.";
const CONFLICT: &str = "Someone changed the code owners since you opened this page. Nothing was saved.";

// `review.setPathOwners`, Invalid, after "rule <n>: ": the reasons that are about the rule's owners.
const NO_SUCH_OWNER: &str = "no user with the handle ";
const MAY_NOT_REVIEW: &str = " may not review this repository";
const NAMED_TWICE: &str = " is named twice";
const NO_OWNER: &str = "a rule needs an owner";

/// One rule of the form.
#[derive(Default, Serialize)]
struct Row {
    /// The number in the field names and labels, from 1.
    n: usize,
    pattern: String,
    /// Handles, separated by commas.
    owners: String,
    remove: bool,
    /// The pattern has no wildcard and no trailing `/`.
    one_file: bool,
    /// What the owners' rights mean for the rule.
    note: Option<String>,
    /// What a refused save says of this rule.
    error: Option<String>,
    bad_pattern: bool,
    bad_owners: bool,
}

/// One rule of the stored list, as a conflict shows it.
#[derive(Serialize)]
struct Stored {
    pattern: String,
    owners: String,
}

/// The Code owners panel as drawn.
#[derive(Default, Serialize)]
pub(super) struct OwnersForm {
    rows: Vec<Row>,
    /// The row that adds a rule.
    add: Row,
    /// How many rules there are now, when the list was read.
    count: Option<usize>,
    max: usize,
    /// The revision the form sends back.
    revision: i64,
    /// The stored list, shown under the entries after a conflict.
    stored: Option<Vec<Stored>>,
    banner: Option<Banner>,
    /// The list could not be read: there is no form.
    unreadable: bool,
}

/// What a refused save leaves for the panel.
#[derive(Default)]
pub(super) struct RefusedOwners {
    rows: Vec<Row>,
    add: Row,
    revision: i64,
    /// The stored list moved since it was shown.
    conflict: bool,
    banner: Option<Banner>,
}

/// The handles of an owners field. A display name may hold a comma, so only a comma after a `#1234` ends a handle.
fn handles(typed: &str) -> Vec<String> {
    let mut handles = Vec::new();
    let mut held = String::new();
    for piece in typed.split(',') {
        if !held.is_empty() {
            held.push(',');
        }
        held.push_str(piece);
        let end = held.trim_end().rsplit_once('#');
        if end.is_some_and(|(_, d)| d.len() == 4 && d.bytes().all(|b| b.is_ascii_digit())) {
            handles.push(std::mem::take(&mut held).trim().to_string());
        }
    }
    let rest = held.trim().trim_end_matches(',').trim_end();
    if !rest.is_empty() {
        handles.push(rest.to_string());
    }
    handles
}

/// What the rights in the `stored` list say of a row.
fn note(row: &Row, stored: &PathOwners) -> Option<String> {
    if row.pattern.is_empty() {
        return None;
    }
    const NOBODY: &str = "Nobody can meet this rule:";
    const BLOCKED: &str =
        "Merge requests that change a matching path cannot be merged until the owners are changed or \
                           the rule is removed.";
    let typed = handles(&row.owners);
    if typed.is_empty() {
        let emptied = stored
            .rules
            .iter()
            .any(|r| r.pattern == row.pattern && r.owners.is_empty());
        return emptied.then(|| format!("{NOBODY} no owner is left on it. {BLOCKED}"));
    }
    let named = |is: fn(&RuleOwner) -> bool| -> Vec<&str> {
        let owners = stored.rules.iter().flat_map(|r| &r.owners).filter(|o| is(o));
        let handles: HashSet<String> = owners.map(|o| o.handle.to_lowercase()).collect();
        let typed = typed.iter().map(String::as_str);
        typed
            .filter(|handle| handles.contains(&handle.to_lowercase()))
            .collect()
    };
    let without = named(|o| o.may_review == Some(false));
    let unread = named(|o| o.right_unread);
    if without.len() == typed.len() {
        return Some(format!(
            "{NOBODY} none of its owners may review this repository. {BLOCKED}"
        ));
    }
    let mut notes = Vec::new();
    if !without.is_empty() {
        notes.push(format!(
            "{} may no longer review this repository. Kept on the list; their approval does not count.",
            without.join(", ")
        ));
    }
    if !unread.is_empty() {
        notes.push(format!(
            "Whether {} may review this repository could not be read right now.",
            unread.join(", ")
        ));
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}

fn stored_rows(stored: &PathOwners) -> Vec<Row> {
    stored
        .rules
        .iter()
        .map(|rule| Row {
            pattern: rule.pattern.clone(),
            owners: rule
                .owners
                .iter()
                .map(|o| o.handle.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            ..Row::default()
        })
        .collect()
}

/// The panel over the stored list in `rules` (none: the rules were not read) and a refused save; none from a gateway
/// without code owners.
pub(super) fn owners_form(rules: Option<&RepositoryRules>, refused: Option<RefusedOwners>) -> Option<OwnersForm> {
    let stored = match rules {
        Some(rules) => Some(rules.path_owners.as_ref()?),
        None => None,
    };
    let mut form = OwnersForm {
        max: MAX_RULES,
        count: stored.map(|s| s.rules.len()),
        revision: stored.map_or(0, |s| s.revision),
        ..OwnersForm::default()
    };
    match refused {
        None => match stored {
            Some(stored) => form.rows = stored_rows(stored),
            // Without the list there is no form: an empty one would wipe the rules when saved.
            None => {
                form.banner = Some(Banner::err(UNAVAILABLE));
                form.unreadable = true;
            }
        },
        Some(refused) => {
            form.rows = refused.rows;
            form.add = refused.add;
            form.banner = refused.banner;
            // Only a conflict moves the form to the stored list; any other refusal keeps the revision typed over.
            form.revision = refused.revision;
            if refused.conflict {
                let tail = match stored {
                    Some(stored) => {
                        form.revision = stored.revision;
                        form.stored = Some(
                            stored_rows(stored)
                                .into_iter()
                                .map(|row| Stored {
                                    pattern: row.pattern,
                                    owners: row.owners,
                                })
                                .collect(),
                        );
                        "Your entries are kept: compare them with the stored list and save again to replace it."
                    }
                    None => "Your entries are kept. The stored list cannot be read right now: try again later.",
                };
                form.banner = Some(Banner::err(format!("{CONFLICT} {tail}")));
            }
        }
    }
    for (n, row) in (1..).zip(form.rows.iter_mut().chain([&mut form.add])) {
        row.n = n;
        row.one_file =
            !row.pattern.is_empty() && !row.bad_pattern && !row.pattern.contains('*') && !row.pattern.ends_with('/');
    }
    if let Some(stored) = stored {
        for row in &mut form.rows {
            row.note = note(row, stored);
        }
    }
    Some(form)
}

/// Puts what review refused a save for at the rule it names. `sent` holds the form row of each rule sent, the add
/// row being `refused.rows.len()`.
fn refuse(refused: &mut RefusedOwners, sent: &[usize], reason: &str) {
    let named = reason
        .strip_prefix("rule ")
        .and_then(|rest| rest.split_once(": "))
        .and_then(|(number, why)| {
            let index = number.parse::<usize>().ok()?.checked_sub(1)?;
            Some((*sent.get(index)?, why))
        });
    let Some((index, why)) = named else {
        refused.banner = Some(Banner::err(format!(
            "The code owners are refused: {reason}. Nothing was saved."
        )));
        return;
    };
    let row = match refused.rows.get_mut(index) {
        Some(row) => row,
        None => &mut refused.add,
    };
    if let Some(handle) = why.strip_prefix(NO_SUCH_OWNER) {
        row.bad_owners = true;
        refused.banner = Some(Banner {
            class: "err",
            lead: "No account has the handle ",
            name: Some(handle.to_string()),
            tail: ". Nothing was saved.".to_string(),
        });
    } else if let Some(handle) = why.strip_suffix(MAY_NOT_REVIEW) {
        row.bad_owners = true;
        refused.banner = Some(Banner {
            class: "err",
            lead: "",
            name: Some(handle.to_string()),
            tail: " may not review this repository, so cannot be added as an owner. Nothing was saved.".to_string(),
        });
    } else {
        let owners = why == NO_OWNER
            || why.ends_with(NAMED_TWICE)
            || why.ends_with(" owners")
            || why.starts_with("an owner's handle");
        row.bad_owners = owners;
        row.bad_pattern = !owners;
        row.error = Some(format!("Rule {}: {why}.", index + 1));
    }
}

/// The form as posted; none when it is not the one the page draws.
fn typed(fields: &Fields) -> Option<RefusedOwners> {
    let revision = fields.first("shown_revision")?.parse::<i64>().ok()?;
    let removed = fields.all("remove");
    let rows = fields
        .prefixed(PATTERN)
        .map(|(number, pattern)| {
            Some(Row {
                pattern: pattern.trim().to_string(),
                owners: fields.first(&format!("{OWNERS}{number}"))?.to_string(),
                remove: removed.iter().any(|r| r == number),
                ..Row::default()
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(RefusedOwners {
        rows,
        add: Row {
            pattern: fields.text("add_pattern").trim().to_string(),
            owners: fields.text("add_owners"),
            ..Row::default()
        },
        revision,
        ..RefusedOwners::default()
    })
}

/// The list the form asks for, the rows not removed and then the added rule, and the form row of each.
fn wanted(typed: &RefusedOwners) -> (Vec<SetOwnerRule>, Vec<usize>) {
    let adds = !typed.add.pattern.is_empty() || !typed.add.owners.trim().is_empty();
    typed
        .rows
        .iter()
        .chain(adds.then_some(&typed.add))
        .enumerate()
        .filter(|(_, row)| !row.remove)
        .map(|(index, row)| {
            let rule = SetOwnerRule {
                pattern: row.pattern.clone(),
                owners: handles(&row.owners),
            };
            (rule, index)
        })
        .unzip()
}

/// Saves the list the form holds against the revision the page showed and goes back to the Settings tab; a refusal
/// is the Settings tab again with what was typed.
pub(super) async fn set_path_owners(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    let (session, repository) =
        match checked_write(&portal, session, fields.first("csrf"), &id, "set code owners").await {
            Ok(write) => write,
            Err(response) => return *response,
        };
    let Some(mut typed) = typed(&fields) else {
        tracing::warn!("set code owners on {id} refused: the form is not the one the page draws");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (rules, sent) = wanted(&typed);
    let token = session.login.lock().await.access_token.clone();
    let error = match portal
        .gateway
        .review(&token)
        .set_path_owners(&repository.hex(), &rules, typed.revision)
        .await
    {
        Ok(_) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
        Err(error) => error,
    };
    let status = match &error {
        OpError::Conflict(_) => {
            typed.conflict = true;
            StatusCode::CONFLICT
        }
        OpError::Forbidden(_) => {
            typed.banner = Some(Banner::err("Only a lore admin or owner may change the code owners."));
            StatusCode::FORBIDDEN
        }
        OpError::Invalid(reason) => {
            refuse(&mut typed, &sent, reason);
            StatusCode::BAD_REQUEST
        }
        OpError::Unavailable(_) => {
            typed.banner = Some(Banner::err(UNAVAILABLE));
            StatusCode::SERVICE_UNAVAILABLE
        }
        _ => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
    };
    tracing::warn!("set code owners on {id} refused: {error}");
    let forms = Forms {
        owners: Some(typed),
        ..Forms::default()
    };
    settings_page(&portal, &session, &id, forms, status).await
}

#[cfg(test)]
mod tests {
    use super::handles;

    #[test]
    fn a_comma_ends_a_handle_only_after_its_number() {
        assert_eq!(handles(""), Vec::<String>::new());
        assert_eq!(handles(" Ann#1234 ,Bob Lee#0002, "), ["Ann#1234", "Bob Lee#0002"]);
        assert_eq!(handles("Smith, John#1234, Ann#0001"), ["Smith, John#1234", "Ann#0001"]);
        assert_eq!(handles("Ann#1234, bob"), ["Ann#1234", "bob"]);
    }
}
