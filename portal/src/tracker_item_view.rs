use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cursor_trail::{trail_of, trail_text};
use std::collections::HashMap;

use crate::gateway::tracker_types::{
    Areas, ItemDetail, ItemHistoryEntry, ItemMilestone, Link, Milestones, StepEvent, VocabularyValue,
};
use crate::lore::RepositoryId;
use crate::manage_pages::Banner;
use crate::pages::{ago, rfc3339_ms};
use crate::pages_history::{clock, date};
use crate::tracker_item_detail::item_project_key;
use crate::tracker_item_detail::mutations::{CommentForm, DecisionForm, EditForm, LinkForm, StateForm};
use crate::tracker_milestone_groups::grouped;
use crate::tracker_pages::{encode_key, ProjectChrome};
use crate::views::User;

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct PageParams {
    pub(crate) history_cursor: Option<String>,
    pub(crate) history_trail: Option<String>,
    pub(crate) steps_cursor: Option<String>,
    pub(crate) steps_trail: Option<String>,
    pub(crate) comments_cursor: Option<String>,
    pub(crate) comments_trail: Option<String>,
    pub(crate) links_cursor: Option<String>,
    pub(crate) links_trail: Option<String>,
    pub(crate) decisions_all: Option<String>,
    pub(crate) decisions_cursor: Option<String>,
    pub(crate) decisions_trail: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct SelectOption {
    pub(crate) value: String,
    pub(crate) label: String,
    pub(crate) selected: bool,
}

#[derive(Serialize)]
pub(crate) struct ItemView {
    pub(crate) key: String,
    pub(crate) href: String,
    pub(crate) title: String,
    pub(crate) body_html: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    /// The title of the milestone the item is on; empty for none.
    pub(crate) milestone: String,
    /// The milestone page; empty when the project has no repository to draw it under.
    pub(crate) milestone_href: String,
    /// `due 2027-01-31`; empty when the milestone has no due date, or the item is on none.
    pub(crate) milestone_due: String,
    pub(crate) state: String,
    pub(crate) state_tone: &'static str,
    pub(crate) decision_subject: String,
    pub(crate) owner: String,
    pub(crate) delegate: String,
    pub(crate) version: i64,
    pub(crate) created_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) created_at: String,
    pub(crate) created_ago: String,
    pub(crate) updated_at: String,
    pub(crate) updated_ago: String,
}

/// One open milestone the picker offers.
#[derive(Serialize)]
pub(crate) struct MilestoneChoice {
    /// The roadmap heading drawn above the choice; empty unless it is the first of its group.
    pub(crate) group: String,
    pub(crate) id: String,
    pub(crate) title: String,
    /// `due 2027-01-31` or `no due date`.
    pub(crate) due: String,
    pub(crate) current: bool,
}

/// The writer's milestone picker: one POST button per open milestone and one for none.
#[derive(Serialize)]
pub(crate) struct MilestonePicker {
    pub(crate) action: String,
    pub(crate) expected_version: i64,
    /// The button's label: the title of the milestone the item is on, or `No milestone`.
    pub(crate) label: String,
    pub(crate) none_current: bool,
    pub(crate) choices: Vec<MilestoneChoice>,
}

/// The item's Milestone field: the link or text, and the picker for a writer.
pub(crate) struct MilestoneField {
    pub(crate) title: String,
    pub(crate) href: String,
    pub(crate) due: String,
    pub(crate) picker: Option<MilestonePicker>,
}

/// `/r/{id}/roadmap/{milestone}` under the project's repository; none elsewhere, where the milestone page does not live.
fn milestone_href(chrome: &ProjectChrome, id: &str) -> String {
    match chrome.repo {
        Some(_) => format!("{}/roadmap/{}", chrome.base, encode_key(id)),
        None => String::new(),
    }
}

pub(crate) fn milestone_field(
    chrome: &ProjectChrome,
    on: Option<&ItemMilestone>,
    milestones: &Milestones,
    item_href: &str,
    version: i64,
    writer: bool,
) -> MilestoneField {
    let on = on.filter(|m| !m.id.is_empty());
    let due_of = |id: &str| {
        milestones
            .milestones
            .iter()
            .find(|row| row.milestone.id == id)
            .map(|row| row.milestone.due_date.clone())
            .unwrap_or_default()
    };
    let (title, href, due) = match on {
        Some(m) => {
            let due = due_of(&m.id);
            (
                m.title.clone(),
                milestone_href(chrome, &m.id),
                if due.is_empty() {
                    String::new()
                } else {
                    format!("due {due}")
                },
            )
        }
        None => (String::new(), String::new(), String::new()),
    };
    let picker = writer.then(|| MilestonePicker {
        action: format!("{item_href}/milestone"),
        expected_version: version,
        label: if title.is_empty() {
            "No milestone".to_string()
        } else {
            title.clone()
        },
        none_current: on.is_none(),
        choices: grouped(
            milestones
                .milestones
                .iter()
                .filter(|row| row.milestone.state != "closed"),
        )
        .into_iter()
        .map(|(group, row)| MilestoneChoice {
            group,
            id: row.milestone.id.clone(),
            title: row.milestone.title.clone(),
            due: if row.milestone.due_date.is_empty() {
                "no due date".to_string()
            } else {
                format!("due {}", row.milestone.due_date)
            },
            current: on.is_some_and(|m| m.id == row.milestone.id),
        })
        .collect(),
    });
    MilestoneField {
        title,
        href,
        due,
        picker,
    }
}

/// The milestone page of each milestone of the project by title, for the history line's link; empty without a repository.
pub(crate) fn milestone_hrefs(chrome: &ProjectChrome, milestones: &Milestones) -> HashMap<String, String> {
    if chrome.repo.is_none() {
        return HashMap::new();
    }
    milestones
        .milestones
        .iter()
        .map(|row| (row.milestone.title.clone(), milestone_href(chrome, &row.milestone.id)))
        .collect()
}

#[derive(Serialize)]
pub(crate) struct ClaimView {
    pub(crate) claimed_by: String,
    pub(crate) claimed_for: String,
    pub(crate) claim_model: String,
    pub(crate) expires_at: String,
    pub(crate) expires_in: String,
    pub(crate) expiring_soon: bool,
    pub(crate) lapsed: bool,
}

#[derive(Serialize)]
pub(crate) struct DecisionView {
    pub(crate) what: String,
    pub(crate) quote: String,
    pub(crate) decided_by: String,
    pub(crate) recorded_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) decided_ago: String,
}

#[derive(Serialize)]
pub(crate) struct LinkRow {
    pub(crate) display_kind: String,
    pub(crate) raw_kind: String,
    pub(crate) to_kind: String,
    /// The raw target; never serialized, so no template can print it. A Lore row is read from it.
    #[serde(skip)]
    pub(crate) raw_to: String,
    /// The target the Unlink form posts: empty for a Lore row whose target the caller has not read.
    pub(crate) unlink_to: String,
    /// A Lore row whose target is not read: it shows a placeholder and no id.
    pub(crate) unresolved: bool,
    pub(crate) target_label: String,
    /// Dim text after the label: a resolved commit's revision number and short signature.
    pub(crate) secondary: String,
    pub(crate) href: Option<String>,
    pub(crate) mr_badge: bool,
    pub(crate) external: bool,
    pub(crate) source: String,
    pub(crate) removable: bool,
}

#[derive(Serialize)]
pub(crate) struct LinkGroup {
    pub(crate) title: &'static str,
    pub(crate) rows: Vec<LinkRow>,
}

#[derive(Serialize)]
pub(crate) struct CommentView {
    pub(crate) author: String,
    pub(crate) initials: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) body_html: String,
    pub(crate) created_ago: String,
}

#[derive(Serialize)]
pub(crate) struct HistoryRow {
    pub(crate) version: i64,
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) summary: String,
    /// The summary split around the milestone the entry set, which links to its page.
    pub(crate) link: Option<HistoryLink>,
    pub(crate) when: String,
}

#[derive(Serialize)]
pub(crate) struct HistoryLink {
    pub(crate) before: String,
    pub(crate) title: String,
    pub(crate) href: String,
    pub(crate) after: String,
}

/// A scope extension listed under its submit row.
#[derive(Serialize)]
pub(crate) struct StepExtensionRow {
    pub(crate) kind: String,
    pub(crate) value: String,
    pub(crate) why: String,
}

/// One row of the step log panel.
#[derive(Serialize)]
pub(crate) struct StepLogRow {
    pub(crate) when: String,
    pub(crate) command: String,
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) exit_code: i32,
    pub(crate) state: String,
    pub(crate) detail: String,
    pub(crate) extensions: Vec<StepExtensionRow>,
}

#[derive(Serialize)]
pub(crate) struct PagerLinks {
    pub(crate) prev: Option<String>,
    pub(crate) next: Option<String>,
    pub(crate) latest: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct ItemDetailPage {
    pub(crate) title: String,
    pub(crate) user: Option<User>,
    pub(crate) nav: &'static str,
    pub(crate) tab: &'static str,
    pub(crate) project: ProjectChrome,
    pub(crate) item: ItemView,
    pub(crate) claim: Option<ClaimView>,
    pub(crate) decisions: Vec<DecisionView>,
    pub(crate) decisions_all_href: Option<String>,
    pub(crate) decisions_pager: PagerLinks,
    pub(crate) link_groups: Vec<LinkGroup>,
    pub(crate) links_pager: PagerLinks,
    pub(crate) comments: Vec<CommentView>,
    pub(crate) comments_pager: PagerLinks,
    pub(crate) step_log: Vec<StepLogRow>,
    pub(crate) step_log_pager: PagerLinks,
    pub(crate) history: Vec<HistoryRow>,
    pub(crate) history_pager: PagerLinks,
    pub(crate) banner: Option<Banner>,
    pub(crate) edit_form: EditForm,
    pub(crate) state_form: StateForm,
    pub(crate) comment_form: CommentForm,
    pub(crate) decision_form: DecisionForm,
    pub(crate) link_form: LinkForm,
    pub(crate) types: Vec<SelectOption>,
    pub(crate) priorities: Vec<SelectOption>,
    pub(crate) areas: Vec<SelectOption>,
    pub(crate) milestone_picker: Option<MilestonePicker>,
    pub(crate) states: Vec<SelectOption>,
    pub(crate) link_kinds: Vec<SelectOption>,
    pub(crate) link_to_kinds: Vec<SelectOption>,
    pub(crate) live_flags: String,
}

#[derive(Clone, Default)]
pub(crate) struct QueryState {
    pub(crate) history_cursor: String,
    pub(crate) history_trail: Vec<String>,
    pub(crate) steps_cursor: String,
    pub(crate) steps_trail: Vec<String>,
    pub(crate) comments_cursor: String,
    pub(crate) comments_trail: Vec<String>,
    pub(crate) links_cursor: String,
    pub(crate) links_trail: Vec<String>,
    pub(crate) decisions_all: bool,
    pub(crate) decisions_cursor: String,
    pub(crate) decisions_trail: Vec<String>,
}

impl QueryState {
    pub(crate) fn from_params(p: &PageParams) -> Self {
        let decisions_cursor = p.decisions_cursor.clone().unwrap_or_default();
        let decisions_all = p.decisions_all.as_deref() == Some("1") || !decisions_cursor.is_empty();
        Self {
            history_cursor: p.history_cursor.clone().unwrap_or_default(),
            history_trail: trail_of(p.history_trail.as_deref().unwrap_or_default()),
            steps_cursor: p.steps_cursor.clone().unwrap_or_default(),
            steps_trail: trail_of(p.steps_trail.as_deref().unwrap_or_default()),
            comments_cursor: p.comments_cursor.clone().unwrap_or_default(),
            comments_trail: trail_of(p.comments_trail.as_deref().unwrap_or_default()),
            links_cursor: p.links_cursor.clone().unwrap_or_default(),
            links_trail: trail_of(p.links_trail.as_deref().unwrap_or_default()),
            decisions_all,
            decisions_cursor,
            decisions_trail: trail_of(p.decisions_trail.as_deref().unwrap_or_default()),
        }
    }

    pub(crate) fn href(&self, base: &str) -> String {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        let mut any = false;
        let mut push = |k: &str, v: &str| {
            if !v.is_empty() {
                ser.append_pair(k, v);
                any = true;
            }
        };
        push("history_cursor", &self.history_cursor);
        if !self.history_trail.is_empty() {
            push("history_trail", &trail_text(&self.history_trail));
        }
        push("steps_cursor", &self.steps_cursor);
        if !self.steps_trail.is_empty() {
            push("steps_trail", &trail_text(&self.steps_trail));
        }
        push("comments_cursor", &self.comments_cursor);
        if !self.comments_trail.is_empty() {
            push("comments_trail", &trail_text(&self.comments_trail));
        }
        push("links_cursor", &self.links_cursor);
        if !self.links_trail.is_empty() {
            push("links_trail", &trail_text(&self.links_trail));
        }
        if self.decisions_all {
            push("decisions_all", "1");
        }
        push("decisions_cursor", &self.decisions_cursor);
        if !self.decisions_trail.is_empty() {
            push("decisions_trail", &trail_text(&self.decisions_trail));
        }
        if any {
            format!("{base}?{}", ser.finish())
        } else {
            base.to_string()
        }
    }
}

pub(crate) fn section_pager(
    base: &str,
    state: &QueryState,
    cursor: &str,
    trail: &[String],
    next_cursor: &str,
    set: impl Fn(&mut QueryState, String, Vec<String>),
) -> PagerLinks {
    let prev = (!cursor.is_empty()).then(|| {
        let mut copy = state.clone();
        match trail.split_last() {
            Some((last, before)) => set(&mut copy, last.clone(), before.to_vec()),
            None => set(&mut copy, String::new(), Vec::new()),
        }
        copy.href(base)
    });
    let next = (!next_cursor.is_empty()).then(|| {
        let mut copy = state.clone();
        let mut after = trail.to_vec();
        if !cursor.is_empty() {
            after.push(cursor.to_string());
        }
        set(&mut copy, next_cursor.to_string(), after);
        copy.href(base)
    });
    let latest = (!cursor.is_empty()).then(|| {
        let mut copy = state.clone();
        set(&mut copy, String::new(), Vec::new());
        copy.href(base)
    });
    PagerLinks { prev, next, latest }
}

pub(crate) fn format_utc(raw: &str) -> String {
    match rfc3339_ms(raw) {
        Some(ms) => format!("{} {} UTC", date(ms), clock(ms)),
        None => raw.to_string(),
    }
}

pub(crate) fn format_ago(raw: &str, now: u64) -> String {
    rfc3339_ms(raw).map_or_else(|| "—".to_string(), |ms| ago(ms, now))
}

pub(crate) fn live_vocab_names(values: &[VocabularyValue]) -> Vec<String> {
    let mut live: Vec<&VocabularyValue> = values.iter().filter(|v| !v.archived).collect();
    live.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.name.cmp(&b.name)));
    live.into_iter().map(|v| v.name.clone()).collect()
}

pub(crate) fn select_options(values: Vec<String>, selected_value: &str) -> Vec<SelectOption> {
    let mut out: Vec<SelectOption> = values
        .into_iter()
        .map(|v| SelectOption {
            selected: v == selected_value,
            label: v.clone(),
            value: v,
        })
        .collect();
    if !selected_value.is_empty() && !out.iter().any(|opt| opt.selected) {
        out.push(SelectOption {
            value: selected_value.to_string(),
            label: selected_value.to_string(),
            selected: true,
        });
    }
    out
}

pub(crate) fn area_options(areas: &Areas, selected_id: &str) -> Vec<SelectOption> {
    let mut live: Vec<(&str, &str)> = areas
        .areas
        .iter()
        .filter(|a| !a.archived)
        .map(|a| (a.id.as_str(), a.name.as_str()))
        .collect();
    live.sort_by(|a, b| a.1.cmp(b.1));
    let mut out: Vec<SelectOption> = live
        .into_iter()
        .map(|(id, name)| SelectOption {
            value: id.to_string(),
            label: name.to_string(),
            selected: id == selected_id,
        })
        .collect();
    if !selected_id.is_empty() && !out.iter().any(|opt| opt.selected) {
        let label = areas
            .areas
            .iter()
            .find(|a| a.id == selected_id)
            .map_or_else(|| selected_id.to_string(), |a| a.name.clone());
        out.push(SelectOption {
            value: selected_id.to_string(),
            label,
            selected: true,
        });
    }
    out
}

pub(crate) fn claim_view(detail: &ItemDetail, now: u64) -> Option<ClaimView> {
    let item = &detail.item;
    if item.claimed_by.is_empty() {
        return None;
    }
    let (expires_at, expires_in, expiring_soon, lapsed) = match rfc3339_ms(&item.claim_expires_at) {
        Some(exp_ms) => {
            let formatted = format!("{} {} UTC", date(exp_ms), clock(exp_ms));
            if exp_ms <= now {
                (formatted, String::new(), false, true)
            } else {
                let secs = (exp_ms - now) / 1000;
                let rel = match secs {
                    0..=59 => "in < 1 min".to_string(),
                    60..=3599 => format!("in {} min", secs / 60),
                    3600..=86_399 => format!("in {} h {} min", secs / 3600, (secs % 3600) / 60),
                    _ => format!("in {} d", secs / 86_400),
                };
                (formatted, rel, secs <= 15 * 60, false)
            }
        }
        None => (item.claim_expires_at.clone(), String::new(), false, false),
    };
    Some(ClaimView {
        claimed_by: item.claimed_by.clone(),
        claimed_for: item.claimed_for.clone(),
        claim_model: item.claim_model.clone(),
        expires_at,
        expires_in,
        expiring_soon,
        lapsed,
    })
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

pub(super) fn revision_href(value: &str) -> Option<String> {
    let (repo, sig) = value.split_once(':')?;
    if RepositoryId::parse(repo).is_none()
        || sig.is_empty()
        || sig.len() > 128
        || !sig.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(format!("/r/{repo}/rev/{sig}"))
}

fn inverse_kind(kind: &str) -> String {
    match kind {
        "blocks" => "blocked by".to_string(),
        "duplicates" => "duplicated by".to_string(),
        "mentions" => "mentioned by".to_string(),
        "discovered-from" => "discovered".to_string(),
        "originates-from" => "origin of".to_string(),
        "addresses" => "addressed by".to_string(),
        other => format!("{other} (from)"),
    }
}

pub(crate) fn build_link_groups(links: Vec<Link>, item_key: &str, chrome: &ProjectChrome) -> Vec<LinkGroup> {
    let mut item_rows = Vec::new();
    let mut doc_rows = Vec::new();
    let mut lore_rows = Vec::new();
    let mut external_rows = Vec::new();

    for link in links {
        let is_outgoing = link.from == item_key;
        let display_kind = if is_outgoing {
            link.kind.clone()
        } else {
            inverse_kind(&link.kind)
        };
        let target_label = if is_outgoing {
            link.to.clone()
        } else {
            link.from.clone()
        };
        let removable = is_outgoing && link.kind != "part-of" && link.kind != "addresses";
        let source = if link.source.is_empty() || link.source == "manual" {
            String::new()
        } else {
            link.source.clone()
        };

        let is_doc = (is_outgoing && link.to_kind == "document") || (!is_outgoing && link.kind == "addresses");
        let is_item = (is_outgoing && link.to_kind == "item") || (!is_outgoing && link.kind != "addresses");

        if is_doc {
            // A document link names a document of the item's own project: under the project's base.
            let href = valid_slug(&target_label).then(|| format!("{}/{}", chrome.docs_href, encode_key(&target_label)));
            doc_rows.push(LinkRow {
                display_kind,
                raw_kind: link.kind,
                to_kind: link.to_kind,
                unlink_to: link.to.clone(),
                raw_to: link.to,
                target_label,
                unresolved: false,
                href,
                secondary: String::new(),
                mr_badge: false,
                external: false,
                source,
                removable,
            });
        } else if is_item {
            let href = item_project_key(&target_label).map(|_| chrome.item_href(&target_label));
            item_rows.push(LinkRow {
                display_kind,
                raw_kind: link.kind,
                to_kind: link.to_kind,
                unlink_to: link.to.clone(),
                raw_to: link.to,
                target_label,
                unresolved: false,
                href,
                secondary: String::new(),
                mr_badge: false,
                external: false,
                source,
                removable,
            });
        } else if link.to_kind == "lore-revision" || link.to_kind == "lore-review" {
            // The id stays out of the page until a read the caller may make resolves it (`tracker_item_links`).
            let review = link.to_kind == "lore-review";
            lore_rows.push(LinkRow {
                display_kind,
                raw_kind: link.kind,
                to_kind: link.to_kind,
                raw_to: link.to,
                unlink_to: String::new(),
                target_label: (if review { "merge request" } else { "commit" }).to_string(),
                href: None,
                secondary: String::new(),
                unresolved: true,
                mr_badge: review,
                external: false,
                source,
                removable,
            });
        } else {
            external_rows.push(LinkRow {
                display_kind,
                raw_kind: link.kind,
                to_kind: link.to_kind,
                unlink_to: link.to.clone(),
                raw_to: link.to,
                target_label,
                unresolved: false,
                href: None,
                secondary: String::new(),
                mr_badge: false,
                external: true,
                source,
                removable,
            });
        }
    }

    [
        ("Items", item_rows),
        ("Documents", doc_rows),
        ("Lore revisions & reviews", lore_rows),
        ("External", external_rows),
    ]
    .into_iter()
    .filter(|(_, rows)| !rows.is_empty())
    .map(|(title, rows)| LinkGroup { title, rows })
    .collect()
}

fn val_text(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(arr)) => arr.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "),
        Some(other) => other.to_string(),
    }
}

fn format_link_entry(entry: &Value) -> String {
    let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
    // A Lore target's id is not shown to a viewer who has not read it (decision 5).
    let to = match entry.get("to_kind").and_then(Value::as_str) {
        Some("lore-revision") => "commit",
        Some("lore-review") => "merge request",
        _ => entry.get("to").and_then(Value::as_str).unwrap_or(""),
    };
    match (kind.is_empty(), to.is_empty()) {
        (false, false) => format!("{kind} {to}"),
        (false, true) => kind.to_string(),
        (true, false) => to.to_string(),
        (true, true) => "link".to_string(),
    }
}

/// The step log row of `event`: its time as for history rows, the detail as indented JSON.
pub(crate) fn step_log_row(event: StepEvent, now: u64) -> StepLogRow {
    let when = format_ago(&event.at, now);
    StepLogRow {
        extensions: event
            .extensions
            .into_iter()
            .map(|e| StepExtensionRow {
                kind: e.kind,
                value: e.value,
                why: e.why,
            })
            .collect(),
        when,
        command: event.command,
        actor: if event.recorded_by.is_empty() {
            "a deleted user".to_string()
        } else {
            event.recorded_by
        },
        on_behalf_of: event.on_behalf_of,
        model: event.model,
        exit_code: event.exit_code,
        state: event.state,
        detail: serde_json::to_string_pretty(&event.detail).unwrap_or_default(),
    }
}

pub(crate) fn format_history_entry(
    entry: ItemHistoryEntry,
    now: u64,
    milestone_hrefs: &HashMap<String, String>,
) -> Option<HistoryRow> {
    let mut parts = Vec::new();
    // The clause that names the milestone the entry set, which ends in that title: its index, title and page.
    let mut milestone_at: Option<(usize, String, String)> = None;
    if entry.changes.is_empty() {
        match entry.reason.as_str() {
            "create" | "created" => parts.push("created the item".to_string()),
            "purge" => parts.push("purged deleted user reference".to_string()),
            "link" | "unlink" | "" => return None,
            other => parts.push(other.to_string()),
        }
    } else {
        for (field, pair) in &entry.changes {
            let old = pair.first();
            let new = pair.get(1);
            if field == "links" {
                if let Some(removed) = old.and_then(Value::as_array) {
                    for l in removed {
                        parts.push(format!("unlinked {}", format_link_entry(l)));
                    }
                }
                if let Some(added) = new.and_then(Value::as_array) {
                    for l in added {
                        parts.push(format!("linked {}", format_link_entry(l)));
                    }
                }
                continue;
            }
            if field == "body" {
                let old_s = val_text(old);
                let new_s = val_text(new);
                let msg = if old_s.is_empty() {
                    "set body"
                } else if new_s.is_empty() {
                    "cleared body"
                } else {
                    "updated body"
                };
                parts.push(msg.to_string());
                continue;
            }
            if field == "decision" {
                let what = new
                    .and_then(|v| v.get("what").and_then(Value::as_str))
                    .filter(|s| !s.is_empty());
                match what {
                    Some(w) => parts.push(format!("recorded decision: {w}")),
                    None => parts.push("recorded decision".to_string()),
                }
                continue;
            }
            let old_s = val_text(old);
            let new_s = val_text(new);
            if field == "milestone" && !new_s.is_empty() && old_s != new_s {
                if let Some(href) = milestone_hrefs.get(&new_s) {
                    milestone_at = Some((parts.len(), new_s.clone(), href.clone()));
                }
            }
            if old_s.is_empty() && !new_s.is_empty() {
                parts.push(format!("set {field} to {new_s}"));
            } else if !old_s.is_empty() && new_s.is_empty() {
                parts.push(format!("cleared {field} (was {old_s})"));
            } else if old_s != new_s {
                parts.push(format!("changed {field} from {old_s} to {new_s}"));
            } else {
                parts.push(format!("updated {field}"));
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    let actor = if !entry.actor.is_empty() {
        entry.actor
    } else if entry.reason == "purge" {
        "system".to_string()
    } else {
        "a deleted user".to_string()
    };
    let link = milestone_at.map(|(at, title, href)| {
        let clause = &parts[at];
        let lead = clause.strip_suffix(title.as_str()).unwrap_or(clause);
        let before = match at {
            0 => lead.to_string(),
            _ => format!("{}; {lead}", parts[..at].join("; ")),
        };
        let after = match parts.get(at + 1..) {
            Some(rest) if !rest.is_empty() => format!("; {}", rest.join("; ")),
            _ => String::new(),
        };
        HistoryLink {
            before,
            title,
            href,
            after,
        }
    });
    Some(HistoryRow {
        version: entry.version,
        actor,
        on_behalf_of: entry.on_behalf_of,
        model: entry.model,
        summary: parts.join("; "),
        link,
        when: format_ago(&entry.at, now),
    })
}
