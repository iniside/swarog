//! Item detail view (`GET /t/{key}/i/{item}`, `GET /r/{id}/issues/{n}` under the project's repository) and
//! signed-in item mutations under both.

#[path = "tracker_item_links.rs"]
mod link_titles;
#[path = "tracker_item_mutations.rs"]
mod mutations;
#[path = "tracker_item_view.rs"]
mod view;

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::Deserialize;

use crate::browse_pages::{failed, now_ms, page, signed_in, COUNT_BUDGET};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{
    Areas, CommentPage, DecisionPage, ItemHistoryPage, LinkPage, StepEventPage, Vocabulary, DEFAULT_PAGE_LIMIT, STATES,
};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::Banner;
use crate::merge_request_pages::token;
use crate::read_budget;
use crate::session::Session;
use crate::tracker_items_pages::read_milestones;
use crate::tracker_pages::{
    item_link, known_or_read, project_not_found, split_place, state_tone, valid_project_key, InRepository,
    ProjectChrome,
};
use crate::views::initials;
use crate::{markdown, Portal};

use mutations::{CommentForm, DecisionForm, EditForm, LinkForm, StateForm};
pub(crate) use view::PageParams;
use view::{
    area_options, build_link_groups, claim_view, format_ago, format_history_entry, format_utc, live_vocab_names,
    milestone_field, milestone_hrefs, section_pager, select_options, step_log_row, CommentView, DecisionView,
    HistoryRow, ItemDetailPage, ItemView, QueryState, StepLogRow,
};

pub(crate) const TEMPLATES: [(&str, &str); 1] = [("tracker-item.html", include_str!("templates/tracker-item.html"))];

pub(crate) const LINK_ADD_KINDS: [&str; 5] = ["blocks", "duplicates", "mentions", "discovered-from", "originates-from"];
pub(crate) const LINK_TO_KINDS: [&str; 4] = ["item", "lore-revision", "lore-review", "git-commit"];

/// Public item detail read route, mounted unconditionally with `optional_session` + `anonymous_limiter`.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/t/{key}/i/{item}", get(item_page))
        .route("/r/{id}/issues/{n}", get(item_page))
}

/// Signed-in item mutation routes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    let mut router = Router::new();
    for base in ["/t/{key}/i/{item}", "/r/{id}/issues/{n}"] {
        router = router
            .route(&format!("{base}/fields"), post(mutations::set_fields))
            .route(&format!("{base}/state"), post(mutations::set_state))
            .route(&format!("{base}/milestone"), post(mutations::set_milestone))
            .route(&format!("{base}/comment"), post(mutations::comment))
            .route(&format!("{base}/decision"), post(mutations::record_decision))
            .route(&format!("{base}/link"), post(mutations::link))
            .route(&format!("{base}/unlink"), post(mutations::unlink))
            .route(&format!("{base}/unclaim"), post(mutations::unclaim));
    }
    router
}

/// The path of an item page: `/t/{key}/i/{item}`, or `/r/{id}/issues/{n}` under the project's repository.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct ItemPath {
    key: Option<String>,
    item: Option<String>,
    id: Option<String>,
    n: Option<String>,
}

/// An item page's project key, item key and, under the repository, the repository with its project.
pub(crate) struct Located {
    pub(crate) key: String,
    pub(crate) item: String,
    pub(crate) repo: Option<InRepository>,
}

impl Located {
    /// Resolves `path`: under `/r/{id}` the repository opens with its project and `{n}` becomes `{KEY}-{n}`, which
    /// must name one of the project's items. Answers the page a failure shows.
    pub(crate) async fn find(
        portal: &Portal,
        session: Option<&Session>,
        path: ItemPath,
    ) -> Result<Self, Box<Response>> {
        match path {
            ItemPath {
                key: Some(key),
                item: Some(item),
                ..
            } => Ok(Self { key, item, repo: None }),
            ItemPath {
                id: Some(id),
                n: Some(n),
                ..
            } => {
                let repo = InRepository::open(portal, session, &id).await?;
                let key = repo.project.key.clone();
                let item = format!("{key}-{n}");
                if item_project_key(&item) != Some(key.as_str()) {
                    return Err(Box::new(project_not_found(portal, signed_in(portal, session).await)));
                }
                Ok(Self {
                    key,
                    item,
                    repo: Some(repo),
                })
            }
            _ => Err(Box::new(project_not_found(portal, signed_in(portal, session).await))),
        }
    }

    /// The link to item `item_key` from this page's base ([`item_link`]).
    pub(crate) fn href(&self, item_key: &str) -> String {
        item_link(
            &self.key,
            self.repo.as_ref().map(|repo| repo.view.href.as_str()),
            item_key,
        )
    }
}

#[derive(Default)]
pub(crate) struct KeptForms {
    pub(crate) edit: Option<EditForm>,
    pub(crate) state: Option<StateForm>,
    pub(crate) comment: Option<CommentForm>,
    pub(crate) decision: Option<DecisionForm>,
    pub(crate) link: Option<LinkForm>,
}

enum ReadPage<T> {
    Ok(T),
    Invalid(String),
    NotFound,
}

pub(crate) fn item_project_key(item: &str) -> Option<&str> {
    let (project, n) = item.rsplit_once('-')?;
    if !valid_project_key(project) || n.is_empty() || n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(project)
}

pub(crate) fn parse_flags(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

async fn read_areas(tracker: &Tracker<'_>, project: &str) -> Areas {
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

async fn read_history(tracker: &Tracker<'_>, item: &str, cursor: &str) -> Option<ReadPage<ItemHistoryPage>> {
    read_budget::within(COUNT_BUDGET, "the item's history", async {
        match tracker.item_history(item, cursor, DEFAULT_PAGE_LIMIT).await {
            Ok(page) => Ok(ReadPage::Ok(page)),
            Err(OpError::Invalid(msg)) => Ok(ReadPage::Invalid(msg)),
            Err(OpError::NotFound) => Ok(ReadPage::NotFound),
            Err(error) => Err(error),
        }
    })
    .await
}

/// The step log page at `cursor`. The op answers signed-in callers only, so a visitor reads nothing (no request, the
/// panel stays hidden). A failed or late read is none and marks the page partial ([`read_budget::within`]): the
/// stale banner shows, so a panel left out is never taken for "no events".
async fn read_step_log(
    tracker: &Tracker<'_>,
    signed_in: bool,
    item: &str,
    cursor: &str,
) -> Option<ReadPage<StepEventPage>> {
    if !signed_in {
        return None;
    }
    read_budget::within(COUNT_BUDGET, "the item's step log", async {
        match tracker.step_events(item, cursor, DEFAULT_PAGE_LIMIT).await {
            Ok(page) => Ok(ReadPage::Ok(page)),
            Err(OpError::Invalid(msg)) => Ok(ReadPage::Invalid(msg)),
            Err(OpError::NotFound) => Ok(ReadPage::NotFound),
            Err(error) => Err(error),
        }
    })
    .await
}

async fn read_comments(tracker: &Tracker<'_>, item: &str, cursor: &str) -> Option<ReadPage<CommentPage>> {
    if cursor.is_empty() {
        return None;
    }
    read_budget::within(COUNT_BUDGET, "the item's comments", async {
        match tracker.item_comments(item, cursor, DEFAULT_PAGE_LIMIT).await {
            Ok(page) => Ok(ReadPage::Ok(page)),
            Err(OpError::Invalid(msg)) => Ok(ReadPage::Invalid(msg)),
            Err(OpError::NotFound) => Ok(ReadPage::NotFound),
            Err(error) => Err(error),
        }
    })
    .await
}

async fn read_links(tracker: &Tracker<'_>, item: &str, cursor: &str) -> Option<ReadPage<LinkPage>> {
    if cursor.is_empty() {
        return None;
    }
    read_budget::within(COUNT_BUDGET, "the item's links", async {
        match tracker.item_links(item, cursor, DEFAULT_PAGE_LIMIT).await {
            Ok(page) => Ok(ReadPage::Ok(page)),
            Err(OpError::Invalid(msg)) => Ok(ReadPage::Invalid(msg)),
            Err(OpError::NotFound) => Ok(ReadPage::NotFound),
            Err(error) => Err(error),
        }
    })
    .await
}

async fn read_decisions(
    tracker: &Tracker<'_>,
    project: &str,
    item: &str,
    all: bool,
    cursor: &str,
) -> Option<ReadPage<DecisionPage>> {
    if (!all && cursor.is_empty()) || item_project_key(item).is_none() {
        return None;
    }
    let query = format!("item:{item}");
    read_budget::within(COUNT_BUDGET, "the item's decisions", async {
        match tracker.decisions(project, &query, cursor, DEFAULT_PAGE_LIMIT).await {
            Ok(page) => Ok(ReadPage::Ok(page)),
            Err(OpError::Invalid(msg)) => Ok(ReadPage::Invalid(msg)),
            Err(OpError::NotFound) => Ok(ReadPage::NotFound),
            Err(error) => Err(error),
        }
    })
    .await
}

async fn item_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(path): Path<ItemPath>,
    params: Result<Query<PageParams>, QueryRejection>,
) -> Response {
    let session = session.as_deref();
    let params = params.ok().map(|Query(p)| p).unwrap_or_default();
    let at = match Located::find(&portal, session, path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    render_item_with_forms(&portal, session, at, params, KeptForms::default(), None, StatusCode::OK).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn render_item_with_forms(
    portal: &Portal,
    session: Option<&Session>,
    at: Located,
    params: PageParams,
    kept: KeptForms,
    mut banner: Option<Banner>,
    mut status: StatusCode,
) -> Response {
    let Located { key, item, repo } = at;
    let (key, item) = (key.as_str(), item.as_str());
    let (known, repo_view) = split_place(repo);
    let qstate = QueryState::from_params(&params);
    let bearer = match session {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let (
        project,
        detail,
        areas,
        milestones,
        vocabulary,
        history_res,
        step_log_res,
        comments_res,
        links_res,
        decisions_res,
        user,
    ) = tokio::join!(
        known_or_read(&tracker, key, known),
        tracker.get_item(item),
        read_areas(&tracker, key),
        read_milestones(&tracker, key),
        read_vocabulary(&tracker),
        read_history(&tracker, item, &qstate.history_cursor),
        read_step_log(&tracker, bearer.is_some(), item, &qstate.steps_cursor),
        read_comments(&tracker, item, &qstate.comments_cursor),
        read_links(&tracker, item, &qstate.links_cursor),
        read_decisions(&tracker, key, item, qstate.decisions_all, &qstate.decisions_cursor),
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
    let detail = match detail {
        Ok(detail) if detail.item.project == project.id => detail,
        Ok(_) | Err(OpError::NotFound) => return project_not_found(portal, user),
        Err(error) => return failed(portal, session, &BrowseError::from(error)).await,
    };

    let chrome = ProjectChrome::placed(&project, user.is_some(), repo_view);
    let item_href = chrome.item_href(&detail.item.key);

    let mut invalid_cursor = |msg: String| {
        if banner.is_none() {
            banner = Some(Banner::err(msg));
            if status == StatusCode::OK {
                status = StatusCode::BAD_REQUEST;
            }
        }
    };

    let (history_entries, history_next) = match history_res {
        Some(ReadPage::Ok(page)) => (page.entries, page.next),
        Some(ReadPage::Invalid(msg)) => {
            invalid_cursor(msg);
            (Vec::new(), String::new())
        }
        Some(ReadPage::NotFound) | None => (Vec::new(), String::new()),
    };

    let (step_events, step_log_next) = match step_log_res {
        Some(ReadPage::Ok(page)) => (page.events, page.next),
        Some(ReadPage::Invalid(msg)) => {
            invalid_cursor(msg);
            (Vec::new(), String::new())
        }
        Some(ReadPage::NotFound) | None => (Vec::new(), String::new()),
    };

    let (comments, comments_next) = match comments_res {
        Some(ReadPage::Ok(page)) => (page.comments, page.next),
        Some(ReadPage::Invalid(msg)) => {
            invalid_cursor(msg);
            (detail.comments.clone(), String::new())
        }
        Some(ReadPage::NotFound) | None => {
            let next = if detail.more_comments {
                detail.next_comments.clone()
            } else {
                String::new()
            };
            (detail.comments.clone(), next)
        }
    };

    let (links, links_next) = match links_res {
        Some(ReadPage::Ok(page)) => (page.links, page.next),
        Some(ReadPage::Invalid(msg)) => {
            invalid_cursor(msg);
            (detail.links.clone(), String::new())
        }
        Some(ReadPage::NotFound) | None => {
            let next = if detail.more_links {
                detail.next_links.clone()
            } else {
                String::new()
            };
            (detail.links.clone(), next)
        }
    };

    let (decisions, decisions_next, decisions_all_href) = match decisions_res {
        Some(ReadPage::Ok(page)) => (page.decisions, page.next, None),
        Some(ReadPage::Invalid(msg)) => {
            invalid_cursor(msg);
            (detail.decisions.clone(), String::new(), None)
        }
        Some(ReadPage::NotFound) => (detail.decisions.clone(), String::new(), None),
        None => {
            let all_href = detail.more_decisions.then(|| {
                let mut copy = qstate.clone();
                copy.decisions_all = true;
                copy.decisions_cursor.clear();
                copy.decisions_trail.clear();
                copy.href(&item_href)
            });
            (detail.decisions.clone(), String::new(), all_href)
        }
    };

    let now = now_ms();
    let area_names: HashMap<String, String> = areas.areas.iter().map(|a| (a.id.clone(), a.name.clone())).collect();
    let area_label = if detail.item.area.is_empty() {
        String::new()
    } else {
        area_names
            .get(&detail.item.area)
            .cloned()
            .unwrap_or_else(|| detail.item.area.clone())
    };

    let edit_form = match kept.edit {
        Some(mut form) => {
            form.expected_version = detail.item.version.to_string();
            form
        }
        None => EditForm {
            csrf: None,
            expected_version: detail.item.version.to_string(),
            title: detail.item.title.clone(),
            body: detail.item.body.clone(),
            item_type: detail.item.item_type.clone(),
            priority: detail.item.priority.clone(),
            flags: detail.item.flags.join(", "),
            area: detail.item.area.clone(),
            owner: detail.item.owner.clone(),
            delegate: detail.item.delegate.clone(),
            on_behalf_of: String::new(),
            model: String::new(),
        },
    };
    let state_form = match kept.state {
        Some(mut form) => {
            form.expected_version = detail.item.version.to_string();
            form
        }
        None => StateForm {
            csrf: None,
            expected_version: detail.item.version.to_string(),
            state: detail.item.state.clone(),
            ..StateForm::default()
        },
    };
    let comment_form = kept.comment.unwrap_or_default();
    let decision_form = kept.decision.unwrap_or_default();
    let link_form = kept.link.unwrap_or_else(|| LinkForm {
        kind: LINK_ADD_KINDS[0].to_string(),
        to_kind: LINK_TO_KINDS[0].to_string(),
        ..LinkForm::default()
    });

    let types = select_options(live_vocab_names(&vocabulary.types), &edit_form.item_type);
    let priorities = select_options(live_vocab_names(&vocabulary.priorities), &edit_form.priority);
    let area_opts = area_options(&areas, &edit_form.area);
    let states = select_options(STATES.iter().map(|s| (*s).to_string()).collect(), &state_form.state);
    let link_kinds = select_options(
        LINK_ADD_KINDS.iter().map(|s| (*s).to_string()).collect(),
        &link_form.kind,
    );
    let link_to_kinds = select_options(
        LINK_TO_KINDS.iter().map(|s| (*s).to_string()).collect(),
        &link_form.to_kind,
    );
    let live_flags = live_vocab_names(&vocabulary.flags).join(", ");

    let history_pager = section_pager(
        &item_href,
        &qstate,
        &qstate.history_cursor,
        &qstate.history_trail,
        &history_next,
        |s, c, t| {
            s.history_cursor = c;
            s.history_trail = t;
        },
    );
    let step_log_pager = section_pager(
        &item_href,
        &qstate,
        &qstate.steps_cursor,
        &qstate.steps_trail,
        &step_log_next,
        |s, c, t| {
            s.steps_cursor = c;
            s.steps_trail = t;
        },
    );
    let comments_pager = section_pager(
        &item_href,
        &qstate,
        &qstate.comments_cursor,
        &qstate.comments_trail,
        &comments_next,
        |s, c, t| {
            s.comments_cursor = c;
            s.comments_trail = t;
        },
    );
    let links_pager = section_pager(
        &item_href,
        &qstate,
        &qstate.links_cursor,
        &qstate.links_trail,
        &links_next,
        |s, c, t| {
            s.links_cursor = c;
            s.links_trail = t;
        },
    );
    let decisions_pager = section_pager(
        &item_href,
        &qstate,
        &qstate.decisions_cursor,
        &qstate.decisions_trail,
        &decisions_next,
        |s, c, t| {
            s.decisions_cursor = c;
            s.decisions_trail = t;
        },
    );

    let claim = claim_view(&detail, now);
    let mut link_groups = build_link_groups(links, &detail.item.key, &chrome);
    link_titles::titled(portal, session, bearer.as_deref(), &mut link_groups).await;
    let comments: Vec<CommentView> = comments
        .into_iter()
        .map(|c| {
            let label = if !c.model.is_empty() && !c.on_behalf_of.is_empty() {
                &c.model
            } else {
                &c.author
            };
            CommentView {
                initials: initials(label),
                author: c.author,
                on_behalf_of: c.on_behalf_of,
                model: c.model,
                body_html: markdown::render_plain(&c.body),
                created_ago: format_ago(&c.created_at, now),
            }
        })
        .collect();
    let decisions: Vec<DecisionView> = decisions
        .into_iter()
        .map(|d| DecisionView {
            what: d.what,
            quote: d.quote,
            decided_by: d.decided_by,
            recorded_by: d.recorded_by,
            on_behalf_of: d.on_behalf_of,
            model: d.model,
            decided_ago: format_ago(&d.decided_at, now),
        })
        .collect();
    let step_log: Vec<StepLogRow> = step_events.into_iter().map(|e| step_log_row(e, now)).collect();
    let hrefs = milestone_hrefs(&chrome, &milestones);
    let history: Vec<HistoryRow> = history_entries
        .into_iter()
        .filter_map(|e| format_history_entry(e, now, &hrefs))
        .collect();
    let writer = user.is_some() && chrome.can_write;
    let milestone = milestone_field(
        &chrome,
        detail.item.milestone.as_ref(),
        &milestones,
        &item_href,
        detail.item.version,
        writer,
    );

    let item_view = ItemView {
        key: detail.item.key.clone(),
        href: item_href,
        title: detail.item.title.clone(),
        body_html: markdown::render_plain(&detail.item.body),
        item_type: detail.item.item_type.clone(),
        priority: detail.item.priority.clone(),
        flags: detail.item.flags.clone(),
        area: area_label,
        milestone: milestone.title,
        milestone_href: milestone.href,
        milestone_due: milestone.due,
        state_tone: state_tone(&detail.item.state),
        state: detail.item.state.clone(),
        decision_subject: detail.item.decision_subject.clone(),
        owner: detail.item.owner.clone(),
        delegate: detail.item.delegate.clone(),
        version: detail.item.version,
        created_by: detail.item.created_by.clone(),
        on_behalf_of: detail.item.on_behalf_of.clone(),
        model: detail.item.model.clone(),
        created_at: format_utc(&detail.item.created_at),
        created_ago: format_ago(&detail.item.created_at, now),
        updated_at: format_utc(&detail.item.updated_at),
        updated_ago: format_ago(&detail.item.updated_at, now),
    };

    let model = ItemDetailPage {
        title: detail.item.key,
        user,
        nav: "tracker",
        tab: "items",
        project: chrome,
        item: item_view,
        claim,
        decisions,
        decisions_all_href,
        decisions_pager,
        link_groups,
        links_pager,
        comments,
        comments_pager,
        step_log,
        step_log_pager,
        history,
        history_pager,
        banner,
        edit_form,
        state_form,
        comment_form,
        decision_form,
        link_form,
        types,
        priorities,
        areas: area_opts,
        milestone_picker: milestone.picker,
        states,
        link_kinds,
        link_to_kinds,
        live_flags,
    };
    let mut response = page(portal, "tracker-item.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

#[cfg(test)]
#[path = "tracker_item_detail_tests.rs"]
mod tests;
