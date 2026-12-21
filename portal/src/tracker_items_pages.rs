//! Project item list (`GET /t/{key}`, `GET /t/{key}/items`, `GET /r/{id}/issues`) and item creation
//! (`GET`/`POST /t/{key}/items/new`, `GET`/`POST /r/{id}/issues/new`).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, page, signed_in, COUNT_BUDGET};
use crate::cursor_trail::{trail_of, trail_text};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{
    Areas, Candidate, CreateResult, DocumentSummary, ItemSummary, Milestones, NewItem, Project, Vocabulary,
    VocabularyValue, DEFAULT_PAGE_LIMIT, STATES,
};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::pages::{ago, rfc3339_ms, RepoView};
use crate::read_budget;
use crate::session::Session;
use crate::tracker_milestone_groups::{chip_options, filter_value};
use crate::tracker_pages::{
    banner_of, encode_key, item_link, known_or_read, project_not_found, split_place, state_tone, valid_project_key,
    InRepository, ProjectChrome,
};
use crate::views::User;
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 3] = [
    ("tracker-project.html", include_str!("templates/tracker-project.html")),
    ("tracker-items.html", include_str!("templates/tracker-items.html")),
    ("tracker-item-new.html", include_str!("templates/tracker-item-new.html")),
];

const LIST_FIELDS: [&str; 11] = [
    "title",
    "item_type",
    "priority",
    "flags",
    "area",
    "state",
    "owner",
    "delegate",
    "updated_at",
    "claimed_for",
    "milestone",
];

/// The filter a list with no `q` in its URL uses; `?q=` lists everything.
const DEFAULT_QUERY: &str = "-state:obsolete -state:duplicate";

/// Plan documents the plan chip offers at most; any other plan is reached by typing `plan:<slug>`.
const PLAN_OPTIONS: i64 = 20;

/// The fields a `-field:value` token excludes (`trackerapi::NEGATABLE_FIELDS`).
const NEGATABLE_FIELDS: [&str; 12] = [
    "state",
    "type",
    "priority",
    "flag",
    "area",
    "owner",
    "delegate",
    "claimed_for",
    "on_behalf_of",
    "model",
    "milestone",
    "plan",
];

/// The Sort menu: the `sort:` value and its label; the first is the default and writes no token.
const SORTS: [(&str, &str); 3] = [
    ("new", "Newest"),
    ("updated", "Recently updated"),
    ("priority", "Priority"),
];

/// Public tracker project-item read routes, mounted unconditionally with `optional_session` + `anonymous_limiter`.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/t/{key}", get(project_items))
        .route("/t/{key}/items", get(items_page))
        .route("/r/{id}/issues", get(repository_issues))
}

/// Signed-in tracker project-item routes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/t/{key}/items/new", get(new_item_page).post(create_item))
        .route("/r/{id}/issues/new", get(new_item_page).post(create_item))
}

/// The path of the new-item page: `/t/{key}/items/new`, or `/r/{id}/issues/new` under the project's repository.
#[derive(Default, Deserialize)]
#[serde(default)]
struct NewItemPath {
    key: Option<String>,
    id: Option<String>,
}

/// The project a new-item page is for: its key and, under the repository, the repository with the project.
async fn new_item_place(
    portal: &Portal,
    session: &Session,
    path: NewItemPath,
) -> Result<(String, Option<InRepository>), Response> {
    match path {
        NewItemPath { key: Some(key), .. } => Ok((key, None)),
        NewItemPath { id: Some(id), .. } => {
            let repo = InRepository::open(portal, Some(session), &id).await?;
            Ok((repo.project.key.clone(), Some(repo)))
        }
        NewItemPath { .. } => Err(project_not_found(portal, signed_in(portal, Some(session)).await)),
    }
}

#[derive(Default, Deserialize)]
struct ItemsParams {
    q: Option<String>,
    cursor: Option<String>,
    trail: Option<String>,
}

#[derive(Serialize)]
struct ItemsPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    base_href: String,
    query: String,
    /// The URL carried its own `q`, so an empty list is not the default filter's.
    own_query: bool,
    chips: Vec<FilterChip>,
    sort_label: &'static str,
    sorts: Vec<SortOption>,
    banner: Option<Banner>,
    rows: Vec<ItemRow>,
    prev: Option<String>,
    next: Option<String>,
}

#[derive(Serialize)]
struct FilterChip {
    label: String,
    value: String,
    clear: Option<String>,
    options: Vec<ChipOption>,
    empty: &'static str,
    /// The link of a chip that applies its one filter itself, drawn without a menu.
    toggle: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct ChipOption {
    /// The roadmap heading drawn above the option; empty for none.
    pub(crate) group: String,
    pub(crate) label: String,
    pub(crate) href: String,
    /// A closed milestone: the menu notes it beside the title.
    pub(crate) closed: bool,
    /// A filter word (`no:milestone`, a plan slug), drawn in the mono face.
    pub(crate) mono: bool,
    /// A separator is drawn above the option.
    pub(crate) sep: bool,
    /// The filter word the option writes, noted beside the label; empty for none.
    pub(crate) hint: &'static str,
}

#[derive(Serialize)]
struct SortOption {
    label: &'static str,
    href: String,
    on: bool,
}

#[derive(Serialize)]
struct ItemRow {
    key: String,
    href: String,
    title: String,
    item_type: String,
    priority: String,
    flags: Vec<String>,
    area: String,
    state: String,
    state_tone: &'static str,
    /// The title of the milestone the item is on; empty for none.
    milestone: String,
    /// The milestone page; empty when the project has no repository to draw it under.
    milestone_href: String,
    owner: String,
    delegate: String,
    updated: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct NewItemForm {
    #[serde(skip_serializing)]
    csrf: Option<String>,
    title: String,
    body: String,
    item_type: String,
    priority: String,
    flags: String,
    area: String,
    owner: String,
    delegate: String,
    on_behalf_of: String,
    model: String,
    distinct_because: String,
}

#[derive(Serialize)]
struct SelectOption {
    value: String,
    label: String,
    selected: bool,
}

#[derive(Serialize)]
struct CandidateRow {
    key: String,
    href: String,
    title: String,
    state: String,
    state_tone: &'static str,
}

#[derive(Serialize)]
struct NewItemPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    form: NewItemForm,
    types: Vec<SelectOption>,
    priorities: Vec<SelectOption>,
    areas: Vec<SelectOption>,
    live_flags: String,
    candidates: Vec<CandidateRow>,
    banner: Option<Banner>,
}

pub(crate) async fn read_areas(tracker: &Tracker<'_>, project: &str) -> Areas {
    read_budget::within(COUNT_BUDGET, "the project's areas", async {
        match tracker.areas(project).await {
            Ok(areas) => Ok(Some(areas)),
            Err(OpError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    })
    .await
    .flatten()
    .unwrap_or_default()
}

async fn read_vocabulary(tracker: &Tracker<'_>) -> Vocabulary {
    read_budget::within(COUNT_BUDGET, "the tracker vocabulary", tracker.vocabulary())
        .await
        .unwrap_or_default()
}

/// The list URL; `q` is `None` while the URL has no filter of its own, else it is written even when empty.
fn items_href(base: &str, q: Option<&str>, cursor: &str, trail: &[String]) -> String {
    if q.is_none() && cursor.is_empty() && trail.is_empty() {
        return base.to_string();
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    if let Some(q) = q {
        query.append_pair("q", q.trim());
    }
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
    }
    if !trail.is_empty() {
        query.append_pair("trail", &trail_text(trail));
    }
    format!("{base}?{}", query.finish())
}

/// The first page of the list filtered by `q`.
fn filtered_href(base: &str, q: &str) -> String {
    items_href(base, Some(q), "", &[])
}

fn items_pager(
    base: &str,
    q: Option<&str>,
    cursor: &str,
    trail: &[String],
    next_cursor: &str,
) -> (Option<String>, Option<String>) {
    let prev = (!cursor.is_empty()).then(|| match trail.split_last() {
        Some((last, before)) => items_href(base, q, last, before),
        None => items_href(base, q, "", &[]),
    });
    let next = (!next_cursor.is_empty()).then(|| {
        let mut after = trail.to_vec();
        if !cursor.is_empty() {
            after.push(cursor.to_string());
        }
        items_href(base, q, next_cursor, &after)
    });
    (prev, next)
}

/// The query's words as the module splits them: on whitespace, except inside a double-quoted value that follows a `:`
/// (`milestone:"Ashfall Alpha"`), which stays whole with its quotes.
fn query_tokens(q: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    let mut prev = ' ';
    for (at, ch) in q.char_indices() {
        if quoted {
            if ch == '"' {
                quoted = false;
            }
        } else if ch.is_whitespace() {
            if let Some(from) = start.take() {
                tokens.push(&q[from..at]);
            }
        } else {
            start.get_or_insert(at);
            if ch == '"' && prev == ':' {
                quoted = true;
            }
        }
        prev = ch;
    }
    if let Some(from) = start {
        tokens.push(&q[from..]);
    }
    tokens
}

fn active_filter<'a>(q: &'a str, field: &str) -> Option<&'a str> {
    let prefix = format!("{field}:");
    query_tokens(q)
        .into_iter()
        .find_map(|tok| tok.strip_prefix(&prefix).filter(|val| !val.is_empty()))
}

fn without_filter(q: &str, field: &str) -> String {
    let prefix = format!("{field}:");
    query_tokens(q)
        .into_iter()
        .filter(|tok| !tok.starts_with(&prefix))
        .collect::<Vec<_>>()
        .join(" ")
}

fn without_token(q: &str, token: &str) -> String {
    query_tokens(q)
        .into_iter()
        .filter(|tok| *tok != token)
        .collect::<Vec<_>>()
        .join(" ")
}

fn unquoted(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

/// `q` with `field:value` added, the value quoted as [`filter_value`] writes it.
fn with_filter(q: &str, field: &str, value: &str) -> String {
    let value = filter_value(value).unwrap_or_else(|| value.to_string());
    let trimmed = q.trim();
    if trimmed.is_empty() {
        format!("{field}:{value}")
    } else {
        format!("{trimmed} {field}:{value}")
    }
}

fn live_vocab_names(values: &[VocabularyValue]) -> Vec<String> {
    let mut live: Vec<&VocabularyValue> = values.iter().filter(|v| !v.archived).collect();
    live.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.name.cmp(&b.name)));
    live.into_iter().map(|v| v.name.clone()).collect()
}

/// The chip of an applied filter: it shows `value` and links to the list without it.
fn active_chip(base: &str, label: impl Into<String>, value: String, rest: &str, empty: &'static str) -> FilterChip {
    FilterChip {
        label: label.into(),
        value,
        clear: Some(filtered_href(base, rest)),
        options: Vec::new(),
        empty,
        toggle: None,
    }
}

fn menu_chip(label: &'static str, options: Vec<ChipOption>, empty: &'static str) -> FilterChip {
    FilterChip {
        label: label.to_string(),
        value: String::new(),
        clear: None,
        options,
        empty,
        toggle: None,
    }
}

fn option(label: impl Into<String>, href: String) -> ChipOption {
    ChipOption {
        group: String::new(),
        label: label.into(),
        href,
        closed: false,
        mono: false,
        sep: false,
        hint: "",
    }
}

fn build_chip(
    base: &str,
    q: &str,
    label: &'static str,
    display_of: impl Fn(&str) -> String,
    options: Vec<(String, String)>,
    empty: &'static str,
) -> FilterChip {
    if let Some(active) = active_filter(q, label) {
        let value = display_of(unquoted(active));
        return active_chip(base, label, value, &without_filter(q, label), empty);
    }
    let options = options
        .into_iter()
        .filter(|(value, _)| filter_value(value).is_some())
        .map(|(value, opt_label)| option(opt_label, filtered_href(base, &with_filter(q, label, &value))))
        .collect();
    menu_chip(label, options, empty)
}

/// The fields and tokens of the query's `-field:value` exclusions, in the query's order.
fn exclusions(q: &str) -> Vec<(&str, &str, &str)> {
    query_tokens(q)
        .into_iter()
        .filter_map(|token| {
            let (field, value) = token.strip_prefix('-')?.split_once(':')?;
            (NEGATABLE_FIELDS.contains(&field) && !unquoted(value).is_empty()).then_some((
                field,
                unquoted(value),
                token,
            ))
        })
        .collect()
}

/// `has:field` or `no:field` applied, as a chip of `field` showing `any` or `none`.
fn presence_chip(base: &str, q: &str, field: &'static str, empty: &'static str) -> Option<FilterChip> {
    [("no", "none"), ("has", "any")].into_iter().find_map(|(word, shown)| {
        let token = format!("{word}:{field}");
        query_tokens(q)
            .contains(&token.as_str())
            .then(|| active_chip(base, field, shown.to_string(), &without_token(q, &token), empty))
    })
}

fn sort_of(q: &str) -> &str {
    active_filter(q, "sort").map_or(SORTS[0].0, unquoted)
}

fn sort_label(q: &str) -> &'static str {
    SORTS
        .iter()
        .find(|(value, _)| *value == sort_of(q))
        .map_or(SORTS[0].1, |(_, label)| *label)
}

fn sort_options(base: &str, q: &str) -> Vec<SortOption> {
    let rest = without_filter(q, "sort");
    SORTS
        .iter()
        .map(|&(value, label)| {
            let next = if value == SORTS[0].0 {
                rest.clone()
            } else {
                with_filter(&rest, "sort", value)
            };
            SortOption {
                label,
                href: filtered_href(base, &next),
                on: value == sort_of(q),
            }
        })
        .collect()
}

fn distinct_handles<'a>(
    user: Option<&User>,
    items: &'a [ItemSummary],
    pick: impl Fn(&'a ItemSummary) -> Option<&'a str>,
) -> Vec<(String, String)> {
    let mut seen: Vec<String> = Vec::new();
    if let Some(user) = user {
        if !user.handle.is_empty() {
            seen.push(user.handle.clone());
        }
    }
    for item in items {
        if let Some(handle) = pick(item).filter(|h| !h.is_empty()) {
            if !seen.iter().any(|s| s == handle) {
                seen.push(handle.to_string());
            }
        }
    }
    seen.into_iter().map(|h| (h.clone(), h)).collect()
}

/// The milestone chip: any milestone, the project's milestones by roadmap, open first as the module orders them, and
/// `no:milestone`. Selected, it shows the title, `any` or `none` and clears the filter.
fn milestone_chip(base: &str, q: &str, milestones: &Milestones) -> FilterChip {
    let label = "milestone";
    let empty = "No milestones";
    if let Some(chip) = presence_chip(base, q, label, empty) {
        return chip;
    }
    if let Some(active) = active_filter(q, label) {
        let value = unquoted(active).to_string();
        return active_chip(base, label, value, &without_filter(q, label), empty);
    }
    let mut options = chip_options(milestones, |value| filtered_href(base, &with_filter(q, label, value)));
    if !milestones.milestones.is_empty() {
        let mut any = option("Any milestone", filtered_href(base, &with_filter(q, "has", label)));
        any.hint = "has:milestone";
        options.insert(0, any);
        let mut none = option("no:milestone", filtered_href(base, &with_filter(q, "no", label)));
        none.mono = true;
        none.sep = true;
        options.push(none);
    }
    menu_chip(label, options, empty)
}

/// The "Has delegate" chip: one click writes `has:delegate`. Applied, it clears that token alone.
fn delegate_chip(base: &str, q: &str) -> FilterChip {
    let label = "delegate";
    presence_chip(base, q, label, "").unwrap_or_else(|| {
        let mut chip = menu_chip(label, Vec::new(), "");
        chip.toggle = Some(filtered_href(base, &with_filter(q, "has", label)));
        chip
    })
}

/// The plan chip: any plan, no plan and the project's first plan documents by slug.
fn plan_chip(base: &str, q: &str, plans: &[DocumentSummary]) -> FilterChip {
    let label = "plan";
    let empty = "No plans";
    if let Some(chip) = presence_chip(base, q, label, empty) {
        return chip;
    }
    if let Some(active) = active_filter(q, label) {
        let value = unquoted(active).to_string();
        return active_chip(base, label, value, &without_filter(q, label), empty);
    }
    let mut options: Vec<ChipOption> = [("Any plan", "has"), ("No plan", "no")]
        .into_iter()
        .map(|(shown, word)| {
            let mut opt = option(shown, filtered_href(base, &with_filter(q, word, label)));
            opt.hint = if word == "has" { "has:plan" } else { "no:plan" };
            opt
        })
        .collect();
    options.extend(plans.iter().enumerate().map(|(at, plan)| {
        let mut opt = option(&plan.slug, filtered_href(base, &with_filter(q, label, &plan.slug)));
        opt.mono = true;
        opt.sep = at == 0;
        opt
    }));
    menu_chip(label, options, empty)
}

/// What the filter chips are built from, besides the items listed.
struct ChipInputs<'a> {
    base: &'a str,
    q: &'a str,
    user: Option<&'a User>,
    vocabulary: &'a Vocabulary,
    areas: &'a Areas,
    area_names: &'a HashMap<String, String>,
    milestones: &'a Milestones,
    plans: &'a [DocumentSummary],
}

fn build_chips(inputs: &ChipInputs<'_>, items: &[ItemSummary]) -> Vec<FilterChip> {
    let ChipInputs {
        base,
        q,
        user,
        vocabulary,
        areas,
        area_names,
        milestones,
        plans,
    } = *inputs;
    let mut live_areas: Vec<(&str, &str)> = areas
        .areas
        .iter()
        .filter(|a| !a.archived)
        .map(|a| (a.id.as_str(), a.name.as_str()))
        .collect();
    live_areas.sort_by(|a, b| a.1.cmp(b.1));

    let vocab_opts = |vals: &[VocabularyValue]| {
        live_vocab_names(vals)
            .into_iter()
            .map(|n| (n.clone(), n))
            .collect::<Vec<_>>()
    };

    let chips = vec![
        build_chip(
            base,
            q,
            "state",
            str::to_string,
            STATES.iter().map(|s| ((*s).to_string(), (*s).to_string())).collect(),
            "No states",
        ),
        build_chip(
            base,
            q,
            "type",
            str::to_string,
            vocab_opts(&vocabulary.types),
            "No types",
        ),
        build_chip(
            base,
            q,
            "priority",
            str::to_string,
            vocab_opts(&vocabulary.priorities),
            "No priorities",
        ),
        build_chip(
            base,
            q,
            "flag",
            str::to_string,
            vocab_opts(&vocabulary.flags),
            "No flags",
        ),
        build_chip(
            base,
            q,
            "area",
            |val| area_names.get(val).cloned().unwrap_or_else(|| val.to_string()),
            live_areas
                .into_iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect(),
            "No areas",
        ),
        milestone_chip(base, q, milestones),
        plan_chip(base, q, plans),
        build_chip(
            base,
            q,
            "owner",
            str::to_string,
            distinct_handles(user, items, |i| i.owner.as_deref()),
            "No owners on this page",
        ),
        delegate_chip(base, q),
        build_chip(
            base,
            q,
            "claimed_for",
            str::to_string,
            distinct_handles(user, items, |i| i.claimed_for.as_deref()),
            "No active claims on this page",
        ),
    ];

    // Each exclusion is its own chip beside its field's; one of a field with no chip goes last.
    let mut excluded = exclusions(q);
    let mut all = Vec::with_capacity(chips.len() + excluded.len());
    let negated = |(field, value, token): (&str, &str, &str)| {
        let shown = match field {
            "area" => area_names.get(value).map_or(value, String::as_str),
            _ => value,
        };
        let label = format!("not {field}");
        active_chip(base, label, shown.to_string(), &without_token(q, token), "")
    };
    for chip in chips {
        let field = chip.label.clone();
        all.push(chip);
        let (own, others): (Vec<_>, Vec<_>) = excluded.into_iter().partition(|(f, ..)| *f == field);
        excluded = others;
        all.extend(own.into_iter().map(negated));
    }
    all.extend(excluded.into_iter().map(negated));
    all
}

fn item_row(chrome: &ProjectChrome, item: ItemSummary, area_names: &HashMap<String, String>, now: u64) -> ItemRow {
    let href = chrome.item_href(&item.key);
    let area = item
        .area
        .filter(|a| !a.is_empty())
        .map(|a| area_names.get(&a).cloned().unwrap_or(a))
        .unwrap_or_default();
    let state = item.state.unwrap_or_default();
    let milestone = item.milestone.filter(|m| !m.id.is_empty());
    let milestone_href = match (&milestone, &chrome.repo) {
        (Some(m), Some(_)) => format!("{}/roadmap/{}", chrome.base, encode_key(&m.id)),
        _ => String::new(),
    };
    let updated = item
        .updated_at
        .as_deref()
        .and_then(rfc3339_ms)
        .map(|ms| ago(ms, now))
        .unwrap_or_default();
    ItemRow {
        key: item.key,
        href,
        title: item.title.unwrap_or_default(),
        item_type: item.item_type.unwrap_or_default(),
        priority: item.priority.unwrap_or_default(),
        flags: item.flags.unwrap_or_default(),
        area,
        state_tone: state_tone(&state),
        state,
        milestone: milestone.map(|m| m.title).unwrap_or_default(),
        milestone_href,
        owner: item.owner.unwrap_or_default(),
        delegate: item.delegate.unwrap_or_default(),
        updated,
    }
}

/// The plan documents the plan chip offers; none when the read fails or runs late.
async fn read_plans(tracker: &Tracker<'_>, project: &str) -> Vec<DocumentSummary> {
    read_budget::within(COUNT_BUDGET, "the project's plans", async {
        match tracker.list_documents(project, "plan", "", "", PLAN_OPTIONS).await {
            Ok(page) => Ok(Some(page.documents)),
            Err(OpError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    })
    .await
    .flatten()
    .unwrap_or_default()
}

/// The project's milestones for the filter chip; none when the read fails or runs late.
pub(crate) async fn read_milestones(tracker: &Tracker<'_>, project: &str) -> Milestones {
    read_budget::within(COUNT_BUDGET, "the project's milestones", async {
        match tracker.list_milestones(project).await {
            Ok(milestones) => Ok(Some(milestones)),
            Err(OpError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    })
    .await
    .flatten()
    .unwrap_or_default()
}

async fn project_items(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(key): Path<String>,
    params: Result<Query<ItemsParams>, QueryRejection>,
) -> Response {
    render_items(
        &portal,
        session.as_deref(),
        &key,
        Under::Tracker { items_subpath: false },
        params,
    )
    .await
}

async fn items_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(key): Path<String>,
    params: Result<Query<ItemsParams>, QueryRejection>,
) -> Response {
    render_items(
        &portal,
        session.as_deref(),
        &key,
        Under::Tracker { items_subpath: true },
        params,
    )
    .await
}

async fn repository_issues(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
    params: Result<Query<ItemsParams>, QueryRejection>,
) -> Response {
    let session = session.as_deref();
    let repo = match InRepository::open(&portal, session, &id).await {
        Ok(repo) => repo,
        Err(answer) => return answer,
    };
    let key = repo.project.key.clone();
    render_items(&portal, session, &key, Under::Repository(repo), params).await
}

/// Where an items list is drawn: under `/t/{key}` (`items_subpath` for `/t/{key}/items`) or under its repository,
/// with the project read when the repository opened.
enum Under {
    Tracker { items_subpath: bool },
    Repository(InRepository),
}

async fn render_items(
    portal: &Portal,
    session: Option<&Session>,
    key: &str,
    under: Under,
    params: Result<Query<ItemsParams>, QueryRejection>,
) -> Response {
    let ItemsParams { q, cursor, trail } = params.ok().map(|Query(p)| p).unwrap_or_default();
    let given = q;
    let query = given.clone().unwrap_or_else(|| DEFAULT_QUERY.to_string());
    let cursor = cursor.unwrap_or_default();
    let trail = trail_of(trail.as_deref().unwrap_or_default());
    let bearer = match session {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let fields: Vec<String> = LIST_FIELDS.iter().map(|s| (*s).to_string()).collect();
    let (items_subpath, known, view) = match under {
        Under::Repository(InRepository { view, project }) => (false, Some(project), Some(view)),
        Under::Tracker { items_subpath } => (items_subpath, None, None),
    };
    let (project, areas, milestones, plans, vocabulary, listed, user) = tokio::join!(
        known_or_read(&tracker, key, known),
        read_areas(&tracker, key),
        read_milestones(&tracker, key),
        read_plans(&tracker, key),
        read_vocabulary(&tracker),
        tracker.list_items(key, &query, &fields, &cursor, DEFAULT_PAGE_LIMIT),
        signed_in(portal, session),
    );
    let project = match project {
        Ok(project) if valid_project_key(&project.key) => project,
        Ok(project) => {
            let error = BrowseError::Failed(format!("tracker.get answered invalid key {:?}", project.key));
            return failed(portal, session, &error).await;
        }
        Err(OpError::NotFound) => return project_not_found(portal, user),
        Err(error) => return failed(portal, session, &BrowseError::from(error)).await,
    };
    let chrome = ProjectChrome::placed(&project, user.is_some(), view);
    let base_href = if items_subpath {
        format!("{}/items", chrome.base)
    } else {
        chrome.href.clone()
    };
    let area_names: HashMap<String, String> = areas.areas.iter().map(|a| (a.id.clone(), a.name.clone())).collect();
    let chip_inputs = ChipInputs {
        base: &base_href,
        q: &query,
        user: user.as_ref(),
        vocabulary: &vocabulary,
        areas: &areas,
        area_names: &area_names,
        milestones: &milestones,
        plans: &plans,
    };
    let sort_label = sort_label(&query);
    let sorts = sort_options(&base_href, &query);
    match listed {
        Ok(listed) => {
            let now = now_ms();
            let chips = build_chips(&chip_inputs, &listed.items);
            let (prev, next) = items_pager(&base_href, given.as_deref(), &cursor, &trail, &listed.next);
            let rows = listed
                .items
                .into_iter()
                .map(|item| item_row(&chrome, item, &area_names, now))
                .collect();
            let model = ItemsPage {
                title: format!("{} items", chrome.key),
                user,
                nav: "tracker",
                tab: "items",
                project: chrome,
                base_href,
                query,
                own_query: given.is_some(),
                chips,
                sort_label,
                sorts,
                banner: None,
                rows,
                prev,
                next,
            };
            page(portal, "tracker-items.html", &model)
        }
        Err(OpError::NotFound) => project_not_found(portal, user),
        Err(OpError::Invalid(reason)) => {
            let chips = build_chips(&chip_inputs, &[]);
            let model = ItemsPage {
                title: format!("{} items", chrome.key),
                user,
                nav: "tracker",
                tab: "items",
                project: chrome,
                base_href,
                query,
                own_query: given.is_some(),
                chips,
                sort_label,
                sorts,
                banner: Some(Banner::err(reason)),
                rows: Vec::new(),
                prev: None,
                next: None,
            };
            let mut response = page(portal, "tracker-items.html", &model);
            if response.status() == StatusCode::OK {
                *response.status_mut() = StatusCode::BAD_REQUEST;
            }
            response
        }
        Err(error) => failed(portal, session, &BrowseError::from(error)).await,
    }
}

fn select_options(values: Vec<String>, selected_value: &str, default_first: bool) -> Vec<SelectOption> {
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
    } else if default_first && selected_value.is_empty() {
        if let Some(first) = out.first_mut() {
            first.selected = true;
        }
    }
    out
}

fn area_options(areas: &Areas, selected_id: &str) -> Vec<SelectOption> {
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

#[allow(clippy::too_many_arguments)]
fn render_new_item_model(
    project: Project,
    view: Option<RepoView>,
    areas: Areas,
    vocabulary: Vocabulary,
    user: Option<User>,
    form: NewItemForm,
    candidates: Vec<Candidate>,
    banner: Option<Banner>,
) -> NewItemPage {
    let chrome = ProjectChrome::placed(&project, user.is_some(), view);
    let types = select_options(live_vocab_names(&vocabulary.types), &form.item_type, true);
    let priorities = select_options(live_vocab_names(&vocabulary.priorities), &form.priority, false);
    let areas = area_options(&areas, &form.area);
    let live_flags = live_vocab_names(&vocabulary.flags).join(", ");
    let candidates = candidates
        .into_iter()
        .map(|c| CandidateRow {
            href: chrome.item_href(&c.key),
            state_tone: state_tone(&c.state),
            key: c.key,
            title: c.title,
            state: c.state,
        })
        .collect();
    NewItemPage {
        title: format!("New item in {}", chrome.key),
        user,
        nav: "tracker",
        tab: "items",
        project: chrome,
        form,
        types,
        priorities,
        areas,
        live_flags,
        candidates,
        banner,
    }
}

#[allow(clippy::too_many_arguments)]
async fn render_new_item(
    portal: &Portal,
    session: &Session,
    key: &str,
    repo: Option<InRepository>,
    form: NewItemForm,
    candidates: Vec<Candidate>,
    banner: Option<Banner>,
    status: StatusCode,
) -> Response {
    let bearer = token(session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let (known, view) = split_place(repo);
    let (project, areas, vocabulary, user) = tokio::join!(
        known_or_read(&tracker, key, known),
        read_areas(&tracker, key),
        read_vocabulary(&tracker),
        signed_in(portal, Some(session)),
    );
    let project = match project {
        Ok(project) if valid_project_key(&project.key) => project,
        Ok(project) => {
            let error = BrowseError::Failed(format!("tracker.get answered invalid key {:?}", project.key));
            return failed(portal, Some(session), &error).await;
        }
        Err(OpError::NotFound) => return project_not_found(portal, user),
        Err(error) => return failed(portal, Some(session), &BrowseError::from(error)).await,
    };
    let model = render_new_item_model(project, view, areas, vocabulary, user, form, candidates, banner);
    let mut response = page(portal, "tracker-item-new.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn new_item_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<NewItemPath>,
) -> Response {
    let (key, repo) = match new_item_place(&portal, &session, path).await {
        Ok(place) => place,
        Err(answer) => return answer,
    };
    render_new_item(
        &portal,
        &session,
        &key,
        repo,
        NewItemForm::default(),
        Vec::new(),
        None,
        StatusCode::OK,
    )
    .await
}

async fn create_item(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<NewItemPath>,
    Form(form): Form<NewItemForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker create item refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let (key, repo) = match new_item_place(&portal, &session, path).await {
        Ok(place) => place,
        Err(answer) => return answer,
    };
    let flags: Vec<String> = form
        .flags
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let bearer = token(&session).await;
    let new_item = NewItem {
        title: form.title.trim(),
        body: &form.body,
        item_type: &form.item_type,
        priority: &form.priority,
        flags: &flags,
        area: &form.area,
        owner: form.owner.trim(),
        delegate: form.delegate.trim(),
        on_behalf_of: form.on_behalf_of.trim(),
        model: form.model.trim(),
        distinct_because: form.distinct_because.trim(),
        claim_token: "",
    };
    let result = portal.gateway.tracker(Some(&bearer)).create_item(&key, &new_item).await;
    let error = match result {
        Ok(CreateResult {
            created: Some(item), ..
        }) => {
            if valid_project_key(&item.key) {
                let repo_href = repo.as_ref().map(|repo| repo.view.href.as_str());
                return Redirect::to(&item_link(&key, repo_href, &item.key)).into_response();
            }
            let error = BrowseError::Failed(format!("tracker.createItem answered invalid key {:?}", item.key));
            return failed(&portal, Some(&session), &error).await;
        }
        Ok(CreateResult {
            created: None,
            candidates,
        }) => {
            return render_new_item(&portal, &session, &key, repo, form, candidates, None, StatusCode::OK).await;
        }
        Err(error) => error,
    };
    let Some((status, banner)) = banner_of(&error, "Creating items is unavailable right now. Try again later.") else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    if status == StatusCode::NOT_FOUND {
        return project_not_found(&portal, signed_in(&portal, Some(&session)).await);
    }
    tracing::warn!("tracker create item on {key:?} refused: {error}");
    render_new_item(&portal, &session, &key, repo, form, Vec::new(), Some(banner), status).await
}

#[cfg(test)]
#[path = "tracker_items_pages_tests.rs"]
mod tests;
