//! The milestone page (`GET /r/{id}/roadmap/{milestone}`) and its form: the milestone's progress, description, items grouped by state, linked plans and
//! recent activity over one `getMilestone` answer (`publicMilestone` for a signed-out caller) and one `listItems` filtered
//! to the milestone. A writer also gets the Manage panel (Edit, Close or Reopen, Delete) and the New and Edit forms; each
//! write is one signed-in POST sent at the version the page showed.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::browse_pages::{failed, now_ms, page, signed_in};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{ItemSummary, MilestoneActivity, MAX_PAGE_LIMIT};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::Banner;
use crate::merge_request_pages::token;
use crate::pages_history::DAY_MS;
use crate::session::Session;
use crate::tracker_docs_pages::view::{doc_href, doc_status_tone, format_ago};
use crate::tracker_items_pages::read_areas;
use crate::tracker_pages::{banner_of, encode_key, project_not_found, state_tone, InRepository, ProjectChrome};
use crate::tracker_roadmap_pages::view::{milestone_view, MilestoneView};
use crate::views::User;
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 2] = [
    ("repo-milestone.html", include_str!("templates/repo-milestone.html")),
    (
        "repo-milestone-form.html",
        include_str!("templates/repo-milestone-form.html"),
    ),
];

/// The milestone page, read by anyone who can read the project: mounted with `optional_session` + `anonymous_limiter`.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/roadmap/{milestone}", get(milestone_page))
}

/// Pages of items read for the page, at `MAX_PAGE_LIMIT` each; a milestone with more shows the first of them and says so.
const ITEM_PAGES: usize = 5;
const ITEM_FIELDS: [&str; 7] = ["title", "item_type", "priority", "area", "state", "owner", "delegate"];

/// The body of every POST: the CSRF token, the version the page showed and the form's fields.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct MilestoneForm {
    pub(crate) csrf: Option<String>,
    pub(crate) expected_version: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) due_date: String,
    /// A roadmap id, or empty for no roadmap.
    pub(crate) roadmap: String,
}

/// A roadmap as a link: its page and its name.
#[derive(Clone, Serialize)]
pub(crate) struct RoadmapLink {
    pub(crate) name: String,
    pub(crate) href: String,
}

// ---- the page ----

#[derive(Serialize)]
struct KeyLink {
    key: String,
    href: String,
}

#[derive(Serialize)]
struct Row {
    key: String,
    href: String,
    title: String,
    item_type: String,
    priority: String,
    area: String,
    state: String,
    state_tone: &'static str,
    owner: String,
    delegate: String,
}

#[derive(Serialize)]
struct Group {
    label: &'static str,
    open: bool,
    rows: Vec<Row>,
}

#[derive(Serialize)]
struct NotCounted {
    state: &'static str,
    items: Vec<KeyLink>,
}

/// The Items panel. `state` is `ok`, `unqueryable` (a title with a double quote cannot be filtered on) or `error`.
#[derive(Serialize)]
struct ItemsPanel {
    state: &'static str,
    count: usize,
    /// The count as shown: `N`, or `N+` when more items remain than were read.
    count_text: String,
    more: bool,
    groups: Vec<Group>,
    not_counted: Vec<NotCounted>,
    filter_text: String,
    filter_href: String,
}

#[derive(Serialize)]
struct PlanRow {
    href: String,
    title: String,
    slug: String,
    done: i64,
    total: i64,
    status: String,
    tone: &'static str,
    addresses: String,
}

/// One clause of an activity sentence. `kind` is `added`, `removed`, `moved`, `created`, `due`, `closed`,
/// `reopened` or `changed`.
#[derive(Serialize)]
struct Part {
    kind: &'static str,
    key: String,
    href: String,
    text: String,
    from: String,
    to: String,
}

#[derive(Serialize)]
struct Event {
    actor: String,
    agent: bool,
    model: String,
    on_behalf_of: String,
    ago: String,
    parts: Vec<Part>,
}

#[derive(Serialize)]
struct Manage {
    edit_href: String,
    toggle_href: String,
    toggle_label: &'static str,
    delete_href: String,
    /// The items on the milestone, when the Items panel counted them.
    items: Option<String>,
}

#[derive(Serialize)]
struct MilestonePage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    roadmap_href: String,
    milestone: MilestoneView,
    /// The roadmap the milestone is on; none for no roadmap.
    roadmap: Option<RoadmapLink>,
    version: i64,
    updated: String,
    description_html: String,
    items: ItemsPanel,
    plans: Vec<PlanRow>,
    activity: Vec<Event>,
    manage: Option<Manage>,
    banner: Option<Banner>,
}

fn id_of(value: Option<&Value>) -> Option<&str> {
    value.and_then(|v| v.get("id")).and_then(Value::as_str)
}

fn text_of(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or_default().to_string()
}

/// The clauses of one activity row of milestone `milestone`: a change of an item (`item` names it) or of the milestone.
fn parts(chrome: &ProjectChrome, milestone: &str, activity: &MilestoneActivity) -> Vec<Part> {
    let part = |kind: &'static str, key: &str, text: String, from: String, to: String| Part {
        kind,
        href: if key.is_empty() {
            String::new()
        } else {
            chrome.item_href(key)
        },
        key: key.to_string(),
        text,
        from,
        to,
    };
    let mut out = Vec::new();
    // The module records a creation as one row holding every field with no old value: it reads as the creation alone.
    let creation = activity.item.is_empty()
        && activity
            .changes
            .get("title")
            .is_some_and(|pair| pair.first().is_none_or(Value::is_null));
    if creation {
        out.push(part("created", "", String::new(), String::new(), String::new()));
        return out;
    }
    for (field, pair) in &activity.changes {
        let (old, new) = (pair.first(), pair.get(1));
        let item = activity.item.as_str();
        if item.is_empty() {
            match field.as_str() {
                "title" if old.is_none_or(Value::is_null) => {
                    out.push(part("created", "", String::new(), String::new(), String::new()))
                }
                "due_date" => {
                    let shown = |v: Option<&Value>| match text_of(v) {
                        d if d.is_empty() => "none".to_string(),
                        d => d,
                    };
                    out.push(part("due", "", String::new(), shown(old), shown(new)));
                }
                "state" if text_of(new) == "closed" => {
                    out.push(part("closed", "", String::new(), String::new(), String::new()))
                }
                "state" => out.push(part("reopened", "", String::new(), String::new(), String::new())),
                other => out.push(part(
                    "changed",
                    "",
                    format!("the {}", other.replace('_', " ")),
                    String::new(),
                    String::new(),
                )),
            }
            continue;
        }
        match field.as_str() {
            "milestone" if id_of(new) == Some(milestone) => {
                out.push(part("added", item, String::new(), String::new(), String::new()))
            }
            "milestone" if id_of(old) == Some(milestone) => {
                out.push(part("removed", item, String::new(), String::new(), String::new()))
            }
            // A move between two other milestones in the item's past is not this milestone's.
            "milestone" => {}
            "state" => out.push(part("moved", item, text_of(new), String::new(), String::new())),
            other => out.push(part(
                "changed",
                item,
                other.replace('_', " "),
                String::new(),
                String::new(),
            )),
        }
    }
    out
}

fn events(chrome: &ProjectChrome, milestone: &str, activity: &[MilestoneActivity], now: u64) -> Vec<Event> {
    activity
        .iter()
        .filter_map(|a| {
            let parts = parts(chrome, milestone, a);
            (!parts.is_empty()).then(|| Event {
                actor: a.actor.clone(),
                agent: !a.model.is_empty(),
                model: a.model.clone(),
                on_behalf_of: a.on_behalf_of.clone(),
                ago: format_ago(&a.at, now),
                parts,
            })
        })
        .collect()
}

/// Every item on the milestone titled `title`, over at most [`ITEM_PAGES`] pages; the flag is set when more remain.
async fn read_items(tracker: &Tracker<'_>, project: &str, title: &str) -> Result<(Vec<ItemSummary>, bool), OpError> {
    let query = format!("milestone:\"{title}\"");
    let fields: Vec<String> = ITEM_FIELDS.iter().map(|f| (*f).to_string()).collect();
    let mut items = Vec::new();
    let mut cursor = String::new();
    for _ in 0..ITEM_PAGES {
        let listed = tracker
            .list_items(project, &query, &fields, &cursor, MAX_PAGE_LIMIT)
            .await?;
        items.extend(listed.items);
        if listed.next.is_empty() {
            return Ok((items, false));
        }
        cursor = listed.next;
    }
    Ok((items, true))
}

fn items_panel(
    chrome: &ProjectChrome,
    title: &str,
    read: Option<Result<(Vec<ItemSummary>, bool), OpError>>,
    area_names: &HashMap<String, String>,
) -> ItemsPanel {
    let filter_text = format!("milestone:\"{title}\"");
    let mut panel = ItemsPanel {
        state: "ok",
        count: 0,
        count_text: "0".to_string(),
        more: false,
        groups: Vec::new(),
        not_counted: Vec::new(),
        filter_href: format!("{}?q={}", chrome.href, encode_key(&filter_text)),
        filter_text,
    };
    let (items, more) = match read {
        None => {
            panel.state = "unqueryable";
            return panel;
        }
        Some(Err(error)) => {
            tracing::warn!("the milestone's items could not be read: {error}");
            panel.state = "error";
            return panel;
        }
        Some(Ok(read)) => read,
    };
    panel.count = items.len();
    panel.count_text = if more {
        format!("{}+", items.len())
    } else {
        items.len().to_string()
    };
    panel.more = more;
    let mut groups: [Group; 4] = [
        Group {
            label: "In progress",
            open: true,
            rows: Vec::new(),
        },
        Group {
            label: "Blocked, needs decision, needs check",
            open: true,
            rows: Vec::new(),
        },
        Group {
            label: "Open",
            open: true,
            rows: Vec::new(),
        },
        Group {
            label: "Done",
            open: false,
            rows: Vec::new(),
        },
    ];
    let mut not_counted: [NotCounted; 2] = [
        NotCounted {
            state: "obsolete",
            items: Vec::new(),
        },
        NotCounted {
            state: "duplicate",
            items: Vec::new(),
        },
    ];
    for item in items {
        let state = item.state.clone().unwrap_or_default();
        let at = match state.as_str() {
            "in-progress" => 0,
            "blocked" | "needs-decision" | "needs-check" => 1,
            "open" => 2,
            "done" => 3,
            "obsolete" => {
                not_counted[0].items.push(KeyLink {
                    href: chrome.item_href(&item.key),
                    key: item.key,
                });
                continue;
            }
            "duplicate" => {
                not_counted[1].items.push(KeyLink {
                    href: chrome.item_href(&item.key),
                    key: item.key,
                });
                continue;
            }
            _ => continue,
        };
        let area = item
            .area
            .filter(|a| !a.is_empty())
            .map(|a| area_names.get(&a).cloned().unwrap_or(a))
            .unwrap_or_default();
        groups[at].rows.push(Row {
            href: chrome.item_href(&item.key),
            key: item.key,
            title: item.title.unwrap_or_default(),
            item_type: item.item_type.unwrap_or_default(),
            priority: item.priority.unwrap_or_default(),
            area,
            state_tone: state_tone(&state),
            state,
            owner: item.owner.unwrap_or_default(),
            delegate: item.delegate.unwrap_or_default(),
        });
    }
    panel.groups = groups.into_iter().filter(|g| !g.rows.is_empty()).collect();
    panel.not_counted = not_counted.into_iter().filter(|n| !n.items.is_empty()).collect();
    panel
}

/// The conflict banner: the version the form was read at and, when it could be read again, the one the milestone is at.
fn conflict_text(seen: Option<i64>, current: Option<i64>) -> String {
    match (seen, current) {
        (Some(seen), Some(current)) => format!(
            "Conflict: someone changed this milestone since you loaded it (you saw version {seen}, it is now version {current})."
        ),
        _ => "Conflict: someone changed this milestone since you loaded it.".to_string(),
    }
}

/// A refused write as its status and banner. The tracker's own refusals read as the mockup words them; a milestone that
/// is gone, or an id that is none, is the project-not-found page. Unauthorized and a failed call are the error page.
pub(crate) async fn refusal(
    portal: &Portal,
    session: &Session,
    tracker: &Tracker<'_>,
    project: &str,
    milestone: &str,
    seen: Option<i64>,
    error: OpError,
) -> Result<(StatusCode, Banner), Box<Response>> {
    match &error {
        OpError::NotFound => {
            return Err(Box::new(project_not_found(
                portal,
                signed_in(portal, Some(session)).await,
            )))
        }
        OpError::Forbidden(_) => {
            return Ok((
                StatusCode::FORBIDDEN,
                Banner::err(format!(
                    "Forbidden: you need write access to {project} to change its milestones."
                )),
            ))
        }
        OpError::Conflict(_) => {
            let current = tracker
                .get_milestone(project, milestone)
                .await
                .ok()
                .map(|d| d.row.milestone.version);
            return Ok((StatusCode::CONFLICT, Banner::err(conflict_text(seen, current))));
        }
        _ => {}
    }
    match banner_of(&error, "Changing milestones is unavailable right now. Try again later.") {
        Some(refused) => {
            tracing::warn!("milestone write on {project:?} refused: {error}");
            Ok(refused)
        }
        None => Err(Box::new(failed(portal, Some(session), &BrowseError::from(error)).await)),
    }
}

pub(crate) async fn render_page(
    portal: &Portal,
    session: Option<&Session>,
    opened: InRepository,
    milestone_id: &str,
    refused: Option<(StatusCode, Banner)>,
) -> Response {
    let InRepository { view: repo, project } = opened;
    let bearer = match session {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let (detail, user) = tokio::join!(
        tracker.get_milestone(&project.key, milestone_id),
        signed_in(portal, session)
    );
    let detail = match detail {
        Ok(detail) => detail,
        Err(OpError::NotFound | OpError::Invalid(_)) => return project_not_found(portal, user),
        Err(error) => return failed(portal, session, &BrowseError::from(error)).await,
    };
    let chrome = ProjectChrome::in_repository(&project, user.is_some(), repo);
    let milestone = &detail.row.milestone;
    let (read, areas) = if milestone.title.contains('"') {
        (None, Default::default())
    } else {
        let (read, areas) = tokio::join!(
            read_items(&tracker, &project.key, &milestone.title),
            read_areas(&tracker, &project.key)
        );
        (Some(read), areas)
    };
    let area_names: HashMap<String, String> = areas.areas.iter().map(|a| (a.id.clone(), a.name.clone())).collect();
    let now = now_ms();
    let today = i64::try_from(now / DAY_MS).unwrap_or(0);
    let view = milestone_view(&chrome, &detail.row, today);
    let items = items_panel(&chrome, &milestone.title, read, &area_names);
    let writer = user.is_some() && chrome.can_write;
    let closed = milestone.state == "closed";
    let base = format!("{}/roadmap/{}", chrome.base, encode_key(&milestone.id));
    let manage = writer.then(|| Manage {
        edit_href: format!("{base}/edit"),
        toggle_href: format!("{base}/{}", if closed { "reopen" } else { "close" }),
        toggle_label: if closed { "Reopen milestone" } else { "Close milestone" },
        delete_href: format!("{base}/delete"),
        items: (items.state == "ok").then(|| items.count_text.clone()),
    });
    let (status, banner) = match refused {
        Some((status, banner)) => (status, Some(banner)),
        None => (StatusCode::OK, None),
    };
    let model = MilestonePage {
        title: format!("{} - {} roadmap", milestone.title, chrome.key),
        user,
        nav: "tracker",
        tab: "roadmap",
        roadmap_href: format!("{}/roadmap", chrome.base),
        roadmap: milestone.roadmap.as_ref().map(|r| RoadmapLink {
            name: r.name.clone(),
            href: format!("{}/roadmaps/{}", chrome.base, encode_key(&r.id)),
        }),
        version: milestone.version,
        updated: format_ago(&milestone.updated_at, now),
        description_html: if milestone.description.trim().is_empty() {
            String::new()
        } else {
            crate::markdown::render_plain(&milestone.description)
        },
        plans: detail
            .plans
            .iter()
            .map(|p| PlanRow {
                href: doc_href(&chrome.docs_href, &p.slug),
                title: p.title.clone(),
                slug: p.slug.clone(),
                done: p.done_steps,
                total: p.total_steps,
                tone: doc_status_tone(&p.status),
                status: p.status.clone(),
                addresses: p.addressed.join(", "),
            })
            .collect(),
        activity: events(&chrome, &milestone.id, &detail.activity, now),
        milestone: view,
        items,
        manage,
        banner,
        project: chrome,
    };
    let mut response = page(portal, "repo-milestone.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn milestone_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, milestone)): Path<(String, String)>,
) -> Response {
    let session = session.as_deref();
    let opened = match InRepository::open(&portal, session, &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    render_page(&portal, session, opened, &milestone, None).await
}

#[cfg(test)]
#[path = "tracker_milestone_pages_tests.rs"]
mod tests;
