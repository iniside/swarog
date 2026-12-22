//! The Settings tab's Approvals per branch panel over the numbers `review.rules` answers, and its save
//! (`review.setBranchApprovals`), which sends the whole list the form holds. The listed branches are read by id and
//! called deleted only on Lore's own flag.

use std::collections::HashMap;

use axum::body::Bytes;
use lore_wire::lore::model::v1::Branch;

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
    remove: bool,
    invalid: bool,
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
    remove: bool,
}

/// What a refused save leaves for the panel.
#[derive(Default)]
pub(super) struct RefusedApprovals {
    rows: Vec<Typed>,
    add_branch: String,
    add_approvals: String,
    add_invalid: bool,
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

fn row(id: &str, known: Option<&Known>, value: String, remove: bool, invalid: bool) -> Row {
    let (name, state, what) = match known {
        Some(Known::Live(name)) => (Some(name.clone()), "", name.clone()),
        Some(Known::Deleted) => (None, "deleted", format!("the deleted branch {id}")),
        Some(Known::Unknown) | None => (None, "unknown", format!("the unread branch {id}")),
    };
    Row {
        id: id.to_string(),
        name,
        state,
        what,
        value,
        remove,
        invalid,
    }
}

/// The stored numbers as the conflict banner lists them.
fn stored_line(stored: &BranchApprovals, known: &HashMap<String, Known>) -> String {
    let named: Vec<String> = stored
        .branches
        .iter()
        .map(|b| match known.get(&b.branch) {
            Some(Known::Live(name)) => format!("{name} {}", b.approvals),
            _ => format!("{} {}", b.branch, b.approvals),
        })
        .collect();
    if named.is_empty() {
        "no branch has its own number".to_string()
    } else {
        named.join(", ")
    }
}

/// The panel over the stored list in `rules` (none: the rules were not read) and a refused save; none from a gateway
/// without the numbers.
pub(super) async fn approvals_form(
    opened: &Opened<'_>,
    rules: Option<&RepositoryRules>,
    refused: Option<RefusedApprovals>,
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
    }
    match refused {
        None => {
            form.rows = stored
                .iter()
                .flat_map(|s| &s.branches)
                .map(|b| row(&b.branch, known.get(&b.branch), b.approvals.to_string(), false, false))
                .collect();
        }
        Some(refused) => {
            form.rows = refused
                .rows
                .into_iter()
                .map(|typed| {
                    let invalid = refused.invalid.contains(&typed.branch);
                    row(
                        &typed.branch,
                        known.get(&typed.branch),
                        typed.value,
                        typed.remove,
                        invalid,
                    )
                })
                .collect();
            form.add_branch = refused.add_branch;
            form.add_approvals = refused.add_approvals;
            form.add_invalid = refused.add_invalid;
            form.banner = refused.banner;
            // Only a conflict, which shows the stored list, moves to its revision: any other refusal keeps the one
            // the entries were typed against.
            match stored {
                Some(stored) if refused.conflict => {
                    form.banner = Some(Banner::err(format!(
                        "Someone changed these numbers since you opened this page. Nothing was saved. Stored now: {}. \
                         Your entries are still in the form: check them and save again.",
                        stored_line(stored, &known)
                    )));
                }
                _ => form.revision = refused.revision,
            }
        }
    }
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
    let Some(approvals) = approvals.filter(|_| adds) else {
        return Ok(wanted);
    };
    if name.is_empty() {
        return Err(Refusal::invalid(
            "Choose the branch the number is for. Nothing was saved.",
        ));
    }
    if wanted.len() >= MAX_BRANCHES {
        return Err(Refusal::invalid(format!(
            "At most {MAX_BRANCHES} branches can have their own number. Nothing was saved. Remove one to add another."
        )));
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
    let rows: Vec<Typed> = fields
        .prefixed(ROW)
        .map(|(branch, value)| Typed {
            branch: branch.to_string(),
            value: value.to_string(),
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
                // The banner is written over the stored list; this one stays when it cannot be read.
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
