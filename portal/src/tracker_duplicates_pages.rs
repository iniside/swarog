//! The Duplicates settings page of a project under its repository (`GET /r/{id}/settings/tracker/duplicates`) and
//! its project-admin writes: merge a pair's items (`tracker.mergeItems`, each at the version the list showed), and
//! dismiss or postpone a pair (`tracker.resolvePair`). Only a project admin sees it: anyone else gets the
//! tracker's not-found page. A pair row offers "Merge into" the older item (plan D2); its dialog has a link that swaps
//! it for the other direction.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, page, signed_in, COUNT_BUDGET};
use crate::confirm_dialog::{confirm_href, ConfirmDialog, ConfirmText};
use crate::gateway::tracker_types::{DuplicatePair, DuplicatePairs, Item, ItemSummary};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::pages::rfc3339_ms;
use crate::pages_history::date;
use crate::read_budget;
use crate::session::Session;
use crate::tracker_docs_pages::view::{format_ago, format_utc};
use crate::tracker_pages::{
    banner_of, encode_key, item_link, project_grants, project_not_found, state_tone, InRepository, ProjectChrome,
};
use crate::views::User;
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 1] = [(
    "repo-tracker-duplicates.html",
    include_str!("templates/repo-tracker-duplicates.html"),
)];

/// How many pairs one page lists: each side is read once more for its type, priority, area and milestone.
const PAIR_LIMIT: i64 = 20;

/// The routes under `/r/{id}/settings/tracker/duplicates`, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    let base = "/r/{id}/settings/tracker/duplicates";
    Router::new()
        .route(base, get(duplicates))
        .route(&format!("{base}/merge"), post(merge))
        .route(&format!("{base}/dismiss"), post(dismiss))
        .route(&format!("{base}/later"), post(later))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PageQuery {
    /// The dialog the page renders open (`?confirm=<id>`).
    confirm: Option<String>,
}

#[derive(Deserialize)]
struct PairForm {
    csrf: Option<String>,
    #[serde(default)]
    pair: String,
}

#[derive(Deserialize)]
struct MergeForm {
    csrf: Option<String>,
    #[serde(default)]
    from: String,
    #[serde(default)]
    into: String,
    #[serde(default)]
    from_version: String,
    #[serde(default)]
    into_version: String,
}

/// What a write left for the page to show.
#[derive(Default)]
struct Outcome {
    banner: Option<Banner>,
    merged: Option<MergedView>,
}

#[derive(Serialize)]
struct MergedView {
    from: String,
    into: String,
    into_href: String,
    links: i64,
    comments: i64,
}

#[derive(Serialize)]
struct MilestoneLink {
    title: String,
    href: String,
}

/// One item of a pair. `known` is false when the item read that fills the meta line failed.
#[derive(Serialize)]
struct SideView {
    key: String,
    href: String,
    state: String,
    tone: &'static str,
    title: String,
    known: bool,
    kind: String,
    priority: String,
    area: String,
    milestone: Option<MilestoneLink>,
    updated: String,
}

#[derive(Serialize)]
struct PairView {
    id: String,
    lower: SideView,
    higher: SideView,
    similarity: String,
    /// "Merge into <lower>" (the older item survives, plan D2): the link that opens its dialog.
    merge_id: String,
    merge_href: String,
    merge_label: String,
}

#[derive(Serialize)]
struct Scan {
    last: String,
    next: String,
    count: String,
}

#[derive(Serialize)]
struct DuplicatesPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    subtab: &'static str,
    project: ProjectChrome,
    scan: Scan,
    /// The Duplicates sub-tab's count.
    duplicates_count: String,
    pairs: Vec<PairView>,
    dialogs: Vec<ConfirmDialog>,
    banner: Option<Banner>,
    merged: Option<MergedView>,
    /// The csrf token of the pair forms.
    csrf: String,
    dismiss_href: String,
    later_href: String,
    empty_detail: String,
}

fn page_href(id: &str) -> String {
    format!("/r/{id}/settings/tracker/duplicates")
}

fn count_text(count: usize, more: bool) -> String {
    format!("{count}{}", if more { "+" } else { "" })
}

fn pairs_noun(count: usize, more: bool) -> String {
    format!(
        "{} {}",
        count_text(count, more),
        if count == 1 && !more { "pair" } else { "pairs" }
    )
}

fn next_run(raw: &str) -> String {
    match rfc3339_ms(raw) {
        Some(ms) => date(ms),
        None => raw.to_string(),
    }
}

fn side_view(chrome: &ProjectChrome, summary: &ItemSummary, item: Option<&Item>, now: u64) -> SideView {
    let state = summary.state.clone().unwrap_or_default();
    let known = item.is_some();
    let or = |text: Option<&str>, none: &str| match text {
        Some(text) if !text.is_empty() => text.to_string(),
        _ => none.to_string(),
    };
    SideView {
        key: summary.key.clone(),
        href: chrome.item_href(&summary.key),
        tone: state_tone(&state),
        state,
        title: summary.title.clone().unwrap_or_default(),
        known,
        kind: or(item.map(|i| i.item_type.as_str()), "no type"),
        priority: or(item.map(|i| i.priority.as_str()), "no priority"),
        area: or(item.map(|i| i.area.as_str()), "no area"),
        milestone: item
            .and_then(|i| i.milestone.as_ref())
            .filter(|m| !m.id.is_empty())
            .map(|m| MilestoneLink {
                title: m.title.clone(),
                href: format!("{}/roadmap/{}", chrome.base, encode_key(&m.id)),
            }),
        updated: item.map_or_else(String::new, |i| format_ago(&i.updated_at, now)),
    }
}

/// The items of `pairs` read one by one (the pair summary carries only key, title, state and version), under one
/// budget; an item that fails or runs late is missing from the map and its side shows no meta line.
async fn read_items(portal: &Portal, bearer: &str, pairs: &[DuplicatePair]) -> HashMap<String, Item> {
    let tracker = portal.gateway.tracker(Some(bearer));
    let deadline = tokio::time::Instant::now() + COUNT_BUDGET;
    let mut keys: Vec<&str> = pairs
        .iter()
        .flat_map(|p| [p.lower.key.as_str(), p.higher.key.as_str()])
        .collect();
    keys.sort_unstable();
    keys.dedup();
    let reads = keys.into_iter().map(|key| {
        let tracker = &tracker;
        async move {
            let detail = read_budget::by(deadline, "a duplicate pair's item", tracker.get_item(key)).await;
            detail.map(|d| (key.to_string(), d.item))
        }
    });
    futures::future::join_all(reads).await.into_iter().flatten().collect()
}

fn dialog_for(
    id: &str,
    requested: Option<&str>,
    cancel: &str,
    csrf: &str,
    pair: &DuplicatePair,
    from: &ItemSummary,
    into: &ItemSummary,
) -> ConfirmDialog {
    let (from_key, into_key) = (from.key.as_str(), into.key.as_str());
    ConfirmDialog::new(
        id,
        requested,
        ConfirmText {
            cancel,
            title: &format!("Merge {from_key} into {into_key}?"),
            body: &format!(
                "{from_key} will be marked as duplicate of {into_key}, and its links and comments will move onto {into_key}. {into_key} keeps its own title, fields and milestone. Nothing else changes."
            ),
            action: &format!("{cancel}/merge"),
            csrf,
            submit_label: &format!("Merge into {into_key}"),
        },
    )
    .field("pair", &pair.id)
    .field("from", from_key)
    .field("into", into_key)
    .field("from_version", &from.version.unwrap_or(0).to_string())
    .field("into_version", &into.version.unwrap_or(0).to_string())
}

async fn render(
    portal: &Portal,
    session: &Session,
    at: InRepository,
    outcome: Outcome,
    status: StatusCode,
    requested: Option<&str>,
) -> Response {
    let user = signed_in(portal, Some(session)).await;
    if !project_grants(&at.project, user.is_some(), "admin") {
        return project_not_found(portal, user);
    }
    let repo_id = at.view.href.trim_start_matches("/r/").to_string();
    let chrome = ProjectChrome::in_repository(&at.project, true, at.view);
    let bearer = token(session).await;
    let listed = portal
        .gateway
        .tracker(Some(&bearer))
        .duplicate_pairs(&chrome.key, "", PAIR_LIMIT)
        .await;
    let DuplicatePairs {
        pairs,
        last_scan,
        next_scan,
        next,
    } = match listed {
        Ok(listed) => listed,
        Err(OpError::NotFound | OpError::Forbidden(_)) => return project_not_found(portal, user),
        Err(error) => return failed(portal, Some(session), &BrowseError::from(error)).await,
    };
    let items = read_items(portal, &bearer, &pairs).await;
    let now = now_ms();
    let here = page_href(&repo_id);
    let csrf = session.csrf.clone();
    let mut dialogs = Vec::new();
    let views: Vec<PairView> = pairs
        .iter()
        .map(|pair| {
            let (merge_id, back_id) = (format!("merge-{}", pair.id), format!("merge-{}-back", pair.id));
            let (merge_href, back_href) = (confirm_href(&here, &merge_id), confirm_href(&here, &back_id));
            // The older (lower number) item survives; the second dialog merges the other way.
            let into_lower = dialog_for(&merge_id, requested, &here, &csrf, pair, &pair.higher, &pair.lower).alt(
                &back_id,
                "Merge the other way",
                &back_href,
            );
            let into_higher = dialog_for(&back_id, requested, &here, &csrf, pair, &pair.lower, &pair.higher).alt(
                &merge_id,
                "Merge the other way",
                &merge_href,
            );
            dialogs.push(into_lower);
            dialogs.push(into_higher);
            PairView {
                id: pair.id.clone(),
                lower: side_view(&chrome, &pair.lower, items.get(&pair.lower.key), now),
                higher: side_view(&chrome, &pair.higher, items.get(&pair.higher.key), now),
                similarity: format!("{:.2}", pair.similarity),
                merge_label: format!("Merge into {}", pair.lower.key),
                merge_id,
                merge_href,
            }
        })
        .collect();
    let next_text = if next_scan.is_empty() {
        "—".to_string()
    } else {
        next_run(&next_scan)
    };
    let model = DuplicatesPage {
        title: format!("{} duplicates", chrome.key),
        user,
        nav: "tracker",
        tab: "settings",
        subtab: "duplicates",
        scan: Scan {
            last: if last_scan.is_empty() {
                String::new()
            } else {
                format_utc(&last_scan)
            },
            next: next_text.clone(),
            count: pairs_noun(views.len(), !next.is_empty()),
        },
        duplicates_count: count_text(views.len(), !next.is_empty()),
        empty_detail: if last_scan.is_empty() {
            format!("No weekly run has finished yet. Next run {next_text}.")
        } else {
            format!("The last weekly run found no pairs above the threshold. Next run {next_text}.")
        },
        pairs: views,
        dialogs,
        banner: outcome.banner,
        merged: outcome.merged,
        csrf,
        dismiss_href: format!("{here}/dismiss"),
        later_href: format!("{here}/later"),
        project: chrome,
    };
    let mut response = page(portal, "repo-tracker-duplicates.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn duplicates(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    query: Result<Query<PageQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let PageQuery { confirm } = query.map(|Query(q)| q).unwrap_or_default();
    match InRepository::open(&portal, Some(&session), &id).await {
        Ok(at) => {
            render(
                &portal,
                &session,
                at,
                Outcome::default(),
                StatusCode::OK,
                confirm.as_deref(),
            )
            .await
        }
        Err(response) => response,
    }
}

/// The page a write came from, once its CSRF token is the session's and the caller administers the project; `Err` is
/// the answer.
async fn check_post(
    portal: &Portal,
    session: &Session,
    csrf: Option<&str>,
    id: &str,
    what: &str,
) -> Result<InRepository, Box<Response>> {
    if !csrf_ok(session, csrf) {
        tracing::warn!("tracker {what} refused: the form does not carry the session's CSRF token");
        return Err(Box::new(StatusCode::FORBIDDEN.into_response()));
    }
    let at = InRepository::open(portal, Some(session), id).await.map_err(Box::new)?;
    if !project_grants(&at.project, true, "admin") {
        let user = signed_in(portal, Some(session)).await;
        return Err(Box::new(project_not_found(portal, user)));
    }
    Ok(at)
}

/// The page again with the banner of a refused write.
async fn refused(
    portal: &Portal,
    session: &Session,
    at: InRepository,
    what: &str,
    error: OpError,
    conflict: String,
    unknown: &str,
) -> Response {
    let Some((status, mut banner)) = banner_of(&error, "Duplicate review is unavailable right now. Try again later.")
    else {
        return failed(portal, Some(session), &BrowseError::from(error)).await;
    };
    match error {
        OpError::Conflict(_) => banner = Banner::err(conflict),
        OpError::NotFound => banner = Banner::err(unknown),
        _ => {}
    }
    tracing::warn!("tracker {what} on {:?} refused: {error}", at.project.key);
    let outcome = Outcome {
        banner: Some(banner),
        merged: None,
    };
    render(portal, session, at, outcome, status, None).await
}

async fn resolve(
    portal: Arc<Portal>,
    session: Arc<Session>,
    id: String,
    form: PairForm,
    action: &'static str,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &id, action).await {
        Ok(at) => at,
        Err(response) => return *response,
    };
    let bearer = token(&session).await;
    let project = at.project.key.clone();
    match portal
        .gateway
        .tracker(Some(&bearer))
        .resolve_pair(&project, &form.pair, action)
        .await
    {
        Ok(_) => Redirect::to(&page_href(&id)).into_response(),
        Err(error) => {
            let conflict =
                "Conflict: this pair was resolved since this list was loaded. Reload and review the pairs again."
                    .to_string();
            refused(
                &portal,
                &session,
                at,
                action,
                error,
                conflict,
                "That pair was not found.",
            )
            .await
        }
    }
}

async fn dismiss(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<PairForm>,
) -> Response {
    resolve(portal, session, id, form, "dismiss").await
}

async fn later(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<PairForm>,
) -> Response {
    resolve(portal, session, id, form, "later").await
}

async fn merge(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<MergeForm>,
) -> Response {
    let at = match check_post(&portal, &session, form.csrf.as_deref(), &id, "merge").await {
        Ok(at) => at,
        Err(response) => return *response,
    };
    let (Ok(from_version), Ok(into_version)) = (form.from_version.parse::<i64>(), form.into_version.parse::<i64>())
    else {
        let outcome = Outcome {
            banner: Some(Banner::err(
                "The pair's versions are missing. Reload and review the pair again.",
            )),
            merged: None,
        };
        return render(&portal, &session, at, outcome, StatusCode::BAD_REQUEST, None).await;
    };
    let bearer = token(&session).await;
    match portal
        .gateway
        .tracker(Some(&bearer))
        .merge_items(&form.from, &form.into, from_version, into_version)
        .await
    {
        Ok(done) => {
            let merged = MergedView {
                into_href: item_link(&at.project.key, Some(&at.view.href), &done.into.key),
                from: done.merged.key,
                into: done.into.key,
                links: done.moved_links,
                comments: done.moved_comments,
            };
            let outcome = Outcome {
                banner: None,
                merged: Some(merged),
            };
            render(&portal, &session, at, outcome, StatusCode::OK, None).await
        }
        Err(error) => {
            let conflict = format!(
                "Conflict: {} or {} changed since this list was loaded. Reload and review the pair again.",
                form.from, form.into
            );
            refused(
                &portal,
                &session,
                at,
                "merge",
                error,
                conflict,
                "That item was not found.",
            )
            .await
        }
    }
}

#[cfg(test)]
#[path = "tracker_duplicates_pages_tests.rs"]
mod tests;
