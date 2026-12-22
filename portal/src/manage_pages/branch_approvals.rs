//! The Settings tab's Approvals per branch panel over the numbers `review.rules` answers, and its save
//! (`review.setBranchApprovals`), which sends the whole list the form holds. A save refused because the list changed
//! is answered with a form that holds both changes. The listed branches are read by id and called deleted only on
//! Lore's own flag.

use std::collections::HashMap;

use axum::body::Bytes;
use lore_wire::lore::model::v1::Branch;

use super::merged::{merged, merged_banner, Merged};
use super::*;
use crate::branch_names::{branch_id, id_of, picker_names};
use crate::browse_pages::{open_counting, Opened, COUNT_BUDGET};
use crate::gateway::review::{BranchApproval, BranchApprovals};
use crate::history_pages::gather;
use crate::lore::BranchQuery;
use crate::merge_request_new::branch_of;
use crate::read_budget;
use crate::webhooks_pages::Fields;

/// `reviewapi::MAX_BRANCH_APPROVALS`.
const MAX_BRANCHES: usize = 50;
/// `reviewapi::MAX_APPROVALS_REQUIRED`.
const MAX_APPROVALS: i64 = 10;
/// The prefix of a row's number field, before the branch id.
const ROW: &str = "approvals-";
/// The prefix of the hidden field with the number a row was drawn over, before the branch id.
const SHOWN: &str = "shown-";

const UNAVAILABLE: &str = "Approvals per branch are unavailable right now. Try again later.";

/// A branch of the list as Lore knows it.
enum Known {
    Live(String),
    Deleted,
    Unknown,
}

/// One row of the form.
#[derive(Serialize)]
struct Row {
    id: String,
    /// The branch name; none for a deleted or unread branch, which shows its id and `state`.
    name: Option<String>,
    state: &'static str,
    /// What the row's labels call the branch.
    what: String,
    value: String,
    /// The number of the list at the form's revision, which the form sends back; none when that list lacks the branch.
    shown: Option<i64>,
    remove: bool,
    invalid: bool,
    /// What somebody else did to a row the user changed too.
    note: Option<String>,
}

/// The Approvals per branch panel as drawn.
#[derive(Default, Serialize)]
pub(super) struct ApprovalsForm {
    rows: Vec<Row>,
    /// How many branches have a number now, when the list was read.
    count: Option<usize>,
    max: usize,
    max_approvals: i64,
    /// The revision the form sends back.
    revision: i64,
    /// The names the add select offers.
    options: Vec<String>,
    /// The repository lists more branches than the page read: the added branch is typed.
    cut: bool,
    add_branch: String,
    add_approvals: String,
    add_invalid: bool,
    banner: Option<Banner>,
    /// The list could not be read: there is no form.
    unreadable: bool,
}

/// A row as a refused save posted it.
struct Typed {
    branch: String,
    value: String,
    /// As [`Row::shown`]; none also for a posted text that is no number of approvals.
    shown: Option<i64>,
    remove: bool,
    note: Option<String>,
}

/// What a refused save leaves for the panel.
#[derive(Default)]
pub(super) struct RefusedApprovals {
    rows: Vec<Typed>,
    add_branch: String,
    add_approvals: String,
    add_invalid: bool,
    /// The id of the added branch, once it was found.
    added: Option<String>,
    /// The ids of the rows whose number is out of range.
    invalid: Vec<String>,
    revision: i64,
    /// The stored list moved since it was shown.
    conflict: bool,
    banner: Option<Banner>,
}

/// Each of `ids` as Lore knows it: named by the branch listing, else read by id.
async fn known(opened: &Opened<'_>, ids: &[&str]) -> HashMap<String, Known> {
    let listed: HashMap<String, &Branch> = opened
        .branches
        .entries
        .iter()
        .chain([&opened.default_branch])
        .map(|branch| (id_of(branch), branch))
        .collect();
    let mut known = HashMap::new();
    let mut unlisted = Vec::new();
    for &id in ids {
        match listed.get(id) {
            Some(branch) => {
                known.insert(id.to_string(), Known::Live(branch.name.clone()));
            }
            None => unlisted.push(id),
        }
    }
    let reads: Vec<_> = unlisted
        .iter()
        .map(|&id| async move {
            let Some(bytes) = branch_id(id) else {
                return Known::Unknown;
            };
            match opened.repo.branch(BranchQuery::Id(bytes)).await {
                Ok(branch) if branch.deleted => Known::Deleted,
                Ok(branch) => Known::Live(branch.name),
                Err(error) => {
                    read_budget::failed(&format!("the branch {id} of the approvals list"), &error);
                    Known::Unknown
                }
            }
        })
        .collect();
    let (read, late) = gather(reads, tokio::time::Instant::now() + COUNT_BUDGET).await;
    if late {
        read_budget::late("the branches of the approvals list", COUNT_BUDGET);
    }
    let read = read.into_iter().map(Some).chain(std::iter::repeat_with(|| None));
    for (id, branch) in unlisted.into_iter().zip(read) {
        known.insert(id.to_string(), branch.unwrap_or(Known::Unknown));
    }
    known
}

fn row(typed: Typed, known: Option<&Known>, invalid: bool) -> Row {
    let (name, state) = match known {
        Some(Known::Live(name)) => (Some(name.clone()), ""),
        Some(Known::Deleted) => (None, "deleted"),
        Some(Known::Unknown) | None => (None, "unknown"),
    };
    Row {
        name,
        state,
        what: what(&typed.branch, known),
        id: typed.branch,
        value: typed.value,
        shown: typed.shown,
        remove: typed.remove,
        invalid,
        note: typed.note,
    }
}

/// What a sentence calls branch `id`.
fn what(id: &str, known: Option<&Known>) -> String {
    match known {
        Some(Known::Live(name)) => name.clone(),
        Some(Known::Deleted) => format!("the deleted branch {id}"),
        Some(Known::Unknown) | None => format!("the unread branch {id}"),
    }
}

/// The row of a stored number.
fn stored_row(stored: &BranchApproval) -> Typed {
    Typed {
        branch: stored.branch.clone(),
        value: stored.approvals.to_string(),
        shown: Some(stored.approvals),
        remove: false,
        note: None,
    }
}

/// How somebody else changed the number of the branch called `what`; none when it is the shown one.
fn change(what: &str, shown: Option<i64>, stored: Option<i64>) -> Option<String> {
    match (shown, stored) {
        (None, Some(now)) => Some(format!("{what} added with {now}")),
        (Some(_), None) => Some(format!("{what} removed")),
        (Some(was), Some(now)) if was != now => Some(format!("{what} from {was} to {now}")),
        _ => None,
    }
}

/// What a row the user changed says of the stored list: another number there, or none.
fn note(typed: &Typed, stored: Option<i64>, known: Option<&Known>) -> String {
    match stored {
        Some(now) if typed.remove => format!("Someone else set this to {now}. Saving removes it."),
        Some(now) => format!("Someone else set this to {now}. Saving writes your number."),
        None => {
            let gone = match typed.shown {
                Some(_) => "Someone else removed this number.",
                None => "This branch has no stored number.",
            };
            if matches!(known, Some(Known::Deleted)) {
                format!("{gone} The branch is deleted, so it cannot be added again: tick Remove.")
            } else {
                format!("{gone} Saving adds yours.")
            }
        }
    }
}

/// Moves a save refused by a Conflict onto the `stored` list, keeping what the user changed, and says in its banner what
/// somebody else did.
fn merge(refused: &mut RefusedApprovals, stored: &BranchApprovals, known: &HashMap<String, Known>) {
    let mut numbers: HashMap<&str, i64> = stored
        .branches
        .iter()
        .map(|b| (b.branch.as_str(), b.approvals))
        .collect();
    // An added branch the form or the stored list has too is that row, changed.
    if let Some(added) = refused.added.take() {
        let row = refused.rows.iter_mut().find(|row| row.branch == added);
        if row.is_some() || numbers.contains_key(added.as_str()) {
            refused.add_branch.clear();
            let value = std::mem::take(&mut refused.add_approvals);
            match row {
                Some(row) => (row.value, row.remove) = (value, false),
                None => refused.rows.push(Typed {
                    branch: added,
                    value,
                    shown: None,
                    remove: false,
                    note: None,
                }),
            }
        }
    }
    let mut changes = Vec::new();
    let mut rows = Vec::new();
    for mut row in std::mem::take(&mut refused.rows) {
        let known = known.get(&row.branch);
        let now = numbers.remove(row.branch.as_str());
        changes.extend(change(&what(&row.branch, known), row.shown, now));
        let typed = number(&row.value);
        match (merged(&row.shown, &typed.filter(|_| !row.remove), &now), now) {
            (Merged::Stored, None) => continue,
            (Merged::Typed { .. }, None) if row.remove => continue,
            (Merged::Stored, Some(now)) => {
                (row.value, row.remove, row.note) = (now.to_string(), false, None);
            }
            (Merged::Typed { clash }, _) => {
                row.note = (clash || now.is_none()).then(|| note(&row, now, known));
                // Under a ticked Remove, a number the user left alone still follows the stored one.
                if let Some(now) = now.filter(|_| typed == row.shown) {
                    row.value = now.to_string();
                }
            }
        }
        row.shown = now;
        rows.push(row);
    }
    for added in stored
        .branches
        .iter()
        .filter(|b| numbers.contains_key(b.branch.as_str()))
    {
        changes.extend(change(
            &what(&added.branch, known.get(&added.branch)),
            None,
            Some(added.approvals),
        ));
        rows.push(stored_row(added));
    }
    let held = rows.iter().filter(|row| !row.remove).count() + usize::from(!refused.add_branch.is_empty());
    refused.rows = rows;
    refused.revision = stored.revision;
    refused.banner = Some(merged_banner(
        "these numbers",
        &changes,
        "The form",
        (held > MAX_BRANCHES).then_some((held, MAX_BRANCHES, "branches")),
    ));
}

/// The panel over the stored list in `rules` (none: the rules were not read) and a refused save; none from a gateway
/// without the numbers.
pub(super) async fn approvals_form(
    opened: &Opened<'_>,
    rules: Option<&RepositoryRules>,
    mut refused: Option<RefusedApprovals>,
) -> Option<ApprovalsForm> {
    let stored = match rules {
        Some(rules) => Some(rules.branch_approvals.as_ref()?),
        None => None,
    };
    let mut form = ApprovalsForm {
        max: MAX_BRANCHES,
        max_approvals: MAX_APPROVALS,
        cut: opened.branches.cut,
        ..ApprovalsForm::default()
    };
    if stored.is_none() && refused.is_none() {
        form.banner = Some(Banner::err(UNAVAILABLE));
        form.unreadable = true;
        return Some(form);
    }
    let mut ids: Vec<&str> = stored
        .iter()
        .flat_map(|s| s.branches.iter().map(|b| b.branch.as_str()))
        .collect();
    if let Some(refused) = &refused {
        ids.extend(refused.rows.iter().map(|r| r.branch.as_str()));
    }
    ids.sort_unstable();
    ids.dedup();
    let known = known(opened, &ids).await;
    if let Some(stored) = stored {
        form.count = Some(stored.branches.len());
        form.revision = stored.revision;
        // Any other refusal keeps the revision and the numbers the entries were typed against.
        if let Some(refused) = refused.as_mut().filter(|refused| refused.conflict) {
            merge(refused, stored, &known);
        }
    }
    let mut invalid = Vec::new();
    let rows: Vec<Typed> = match refused {
        None => stored.iter().flat_map(|s| &s.branches).map(stored_row).collect(),
        Some(refused) => {
            form.add_branch = refused.add_branch;
            form.add_approvals = refused.add_approvals;
            form.add_invalid = refused.add_invalid;
            form.banner = refused.banner;
            form.revision = refused.revision;
            invalid = refused.invalid;
            refused.rows
        }
    };
    form.rows = rows
        .into_iter()
        .map(|typed| {
            let (known, invalid) = (known.get(&typed.branch), invalid.contains(&typed.branch));
            row(typed, known, invalid)
        })
        .collect();
    let held: Vec<&str> = form.rows.iter().map(|r| r.id.as_str()).collect();
    let free = opened
        .branches
        .entries
        .iter()
        .filter(|branch| !held.contains(&id_of(branch).as_str()));
    form.options = picker_names(&opened.default_branch, free);
    if held.contains(&id_of(&opened.default_branch).as_str()) {
        form.options.remove(0);
    }
    Some(form)
}

/// A number of approvals as typed.
fn number(typed: &str) -> Option<i64> {
    typed.trim().parse().ok().filter(|n| (0..=MAX_APPROVALS).contains(n))
}

fn out_of_range() -> String {
    format!("Approvals are 0 to {MAX_APPROVALS}. Nothing was saved.")
}

/// A refused save: its status and the panel's banner.
struct Refusal(StatusCode, Banner);

impl Refusal {
    fn invalid(text: impl Into<String>) -> Refusal {
        Refusal(StatusCode::BAD_REQUEST, Banner::err(text))
    }
}

fn missing(name: &str) -> Refusal {
    let banner = Banner {
        class: "err",
        lead: "",
        name: Some(name.to_string()),
        tail: " does not exist. Nothing was saved.".to_string(),
    };
    Refusal(StatusCode::BAD_REQUEST, banner)
}

/// The list `typed` asks for: the rows not removed, then the added branch. What is wrong with an entry is marked on
/// `typed`.
async fn wanted(
    portal: &Portal,
    session: &Session,
    id: &str,
    typed: &mut RefusedApprovals,
) -> Result<Vec<BranchApproval>, Refusal> {
    let mut wanted = Vec::new();
    for row in typed.rows.iter().filter(|row| !row.remove) {
        match number(&row.value) {
            Some(approvals) => wanted.push(BranchApproval {
                branch: row.branch.clone(),
                approvals,
            }),
            None => typed.invalid.push(row.branch.clone()),
        }
    }
    let name = typed.add_branch.as_str();
    let adds = !name.is_empty() || !typed.add_approvals.trim().is_empty();
    let approvals = number(&typed.add_approvals);
    typed.add_invalid = adds && approvals.is_none();
    if !typed.invalid.is_empty() || typed.add_invalid {
        return Err(Refusal::invalid(out_of_range()));
    }
    if wanted.len() + usize::from(adds) > MAX_BRANCHES {
        return Err(Refusal::invalid(format!(
            "At most {MAX_BRANCHES} branches can have their own number. Nothing was saved. Remove one to add another."
        )));
    }
    let Some(approvals) = approvals.filter(|_| adds) else {
        return Ok(wanted);
    };
    if name.is_empty() {
        return Err(Refusal::invalid(
            "Choose the branch the number is for. Nothing was saved.",
        ));
    }
    let branch = match open_counting(portal, Some(session), id, false).await {
        Ok(opened) => branch_of(&opened, name).await,
        Err(error) => Err(error),
    };
    let branch = match branch {
        Ok(Some(branch)) => id_of(&branch),
        Ok(None) => return Err(missing(name)),
        Err(error) => {
            read_budget::failed(&format!("the added branch {name:?}"), &error);
            return Err(Refusal(StatusCode::SERVICE_UNAVAILABLE, Banner::err(UNAVAILABLE)));
        }
    };
    if wanted.iter().any(|b| b.branch == branch) {
        return Err(Refusal::invalid(format!(
            "{name} already has a number. Nothing was saved."
        )));
    }
    typed.added = Some(branch.clone());
    wanted.push(BranchApproval { branch, approvals });
    Ok(wanted)
}

/// Saves the list the form holds against the revision the page showed and goes back to the Settings tab; a refusal
/// is the Settings tab again with what was typed.
pub(super) async fn set_branch_approvals(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    let (session, repository) =
        match checked_write(&portal, session, fields.first("csrf"), &id, "set branch approvals").await {
            Ok(write) => write,
            Err(response) => return *response,
        };
    let removed = fields.all("remove");
    let shown: HashMap<&str, i64> = fields
        .prefixed(SHOWN)
        .filter_map(|(branch, value)| Some((branch, number(value)?)))
        .collect();
    let rows: Vec<Typed> = fields
        .prefixed(ROW)
        .map(|(branch, value)| Typed {
            branch: branch.to_string(),
            value: value.to_string(),
            shown: shown.get(branch).copied(),
            note: None,
            remove: removed.iter().any(|r| r == branch),
        })
        .collect();
    let revision = fields.first("shown_revision").and_then(|r| r.parse::<i64>().ok());
    let Some(revision) = revision.filter(|_| rows.iter().all(|r| branch_id(&r.branch).is_some())) else {
        tracing::warn!("set branch approvals on {id} refused: the form is not the one the page draws");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let mut typed = RefusedApprovals {
        rows,
        add_branch: fields.text("add_branch"),
        add_approvals: fields.text("add_approvals"),
        revision,
        ..RefusedApprovals::default()
    };
    let refusal = match wanted(&portal, &session, &id, &mut typed).await {
        Err(refusal) => refusal,
        Ok(list) => {
            let token = session.login.lock().await.access_token.clone();
            let saved = portal
                .gateway
                .review(&token)
                .set_branch_approvals(&repository.hex(), &list, revision)
                .await;
            let error = match saved {
                Ok(_) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
                Err(error) => error,
            };
            tracing::warn!("set branch approvals on {id} refused: {error}");
            typed.conflict = matches!(error, OpError::Conflict(_));
            let (status, text) = match &error {
                // Merging writes its own banner; this one stays when the stored list cannot be read.
                OpError::Conflict(_) => (
                    StatusCode::CONFLICT,
                    "Someone changed these numbers since you opened this page. Nothing was saved. The stored numbers \
                     cannot be read right now: try again later."
                        .to_string(),
                ),
                OpError::Forbidden(_) => (
                    StatusCode::FORBIDDEN,
                    "Only a lore admin or owner may change the approvals per branch.".to_string(),
                ),
                OpError::Invalid(reason) => (StatusCode::BAD_REQUEST, format!("The approvals are refused: {reason}.")),
                OpError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE.to_string()),
                _ => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
            };
            Refusal(status, Banner::err(text))
        }
    };
    let Refusal(status, banner) = refusal;
    typed.banner = Some(banner);
    let forms = Forms {
        approvals: Some(typed),
        ..Forms::default()
    };
    settings_page(&portal, &session, &id, forms, status).await
}
