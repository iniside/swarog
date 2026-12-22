//! Home `/`, a signed-in user's start page from the portal mockup (`UILayout/portal/index.html`). Its panels, each read
//! on its own:
//! - the open merge requests they are asked to review and their own open ones: `review.list` with `with_review_state`,
//!   whose `review_states` give the "Other reviewers" column (the caller left out) and the reviewer and merge columns;
//! - the recent activity in the repositories they read: `lorehub.activity` and `review.activity` merged by time (the
//!   newest `ACTIVITY_ROWS` kept, grouped by day) and filtered All / Agents / People by `?activity=`; a filter leaves out
//!   the rows whose actor is unknown and says how many;
//! - the locks they hold;
//! - their pinned repositories (`lorehub.pinned`, each with an Unpin form), or, while they pin none, the repositories of
//!   the first `lorehub.list` page by last push.
//!
//! A panel whose read fails says so and the page still renders. The activity panel shows the source that answered under
//! a banner when only one of its two reads failed. A visitor with no session goes to the repositories list.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::branch_names::{ends_of, name_in, names_by_repository};
use crate::browse_pages::{now_ms, open_counts, page, signed_in};
use crate::gateway::review::{ListFilter, MergeRequestPage, ReviewActivityEvent, ReviewActivityPage};
use crate::gateway::{ActivityEvent, ActivityPage, Lock, LockPage, ACTOR_AGENT, ACTOR_PERSON};
use crate::lore::ListedRepository;
use crate::pages::{ago, rfc3339_ms};
use crate::pages_history::{clock, day_label, days, Day};
use crate::read_budget;
use crate::repository_names::{lock_repository, readable, shown};
use crate::review_pages::{row, segment, with_review_state, Row};
use crate::session::Session;
use crate::views::User;
use crate::Portal;

/// Rows of each panel.
const ROWS: u32 = 10;

/// Rows of the activity panel, and the limit of each of its two reads.
const ACTIVITY_ROWS: usize = 30;

/// Who an actor of an activity row is when accounts did not say.
const UNKNOWN_USER: &str = "unknown user";

/// `GET /`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/", get(home))
}

/// A merge request panel: one `review.list` page.
#[derive(Serialize)]
struct Panel {
    /// The open merge requests the filter keeps, past the rows shown too.
    open: i64,
    rows: Vec<Row>,
}

/// A lock the user holds.
#[derive(Serialize)]
struct HeldLock {
    path: String,
    /// The repository's name, else "unknown repository".
    repository: String,
    /// How long it has been held ("7 h"); empty when lorehub sent no time.
    held: String,
    stale: bool,
}

#[derive(Serialize)]
struct Locks {
    /// "3", or "10+" when lorehub holds more than the page shown.
    held: String,
    rows: Vec<HeldLock>,
}

/// The activity panel's filter, `?activity=`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Show {
    All,
    Agents,
    People,
}

impl Show {
    const EACH: [Show; 3] = [Show::All, Show::Agents, Show::People];

    /// `agents` and `people`; anything else is All.
    fn asked(activity: Option<&str>) -> Show {
        match activity {
            Some("agents") => Show::Agents,
            Some("people") => Show::People,
            _ => Show::All,
        }
    }

    /// Whether a row whose actor is of `kind` shows: All keeps every row, the filters only their kind, never an
    /// unknown one (invariant 3).
    fn keeps(self, kind: &str) -> bool {
        match self {
            Show::All => true,
            Show::Agents => kind == ACTOR_AGENT,
            Show::People => kind == ACTOR_PERSON,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Show::All => "All",
            Show::Agents => "Agents",
            Show::People => "People",
        }
    }

    fn href(self) -> &'static str {
        match self {
            Show::All => "/",
            Show::Agents => "/?activity=agents",
            Show::People => "/?activity=people",
        }
    }

    /// The empty state's title and detail.
    fn empty(self) -> (&'static str, &'static str) {
        match self {
            Show::All => (
                "No recent activity",
                "Nothing was pushed or reviewed in your repositories yet.",
            ),
            Show::Agents => (
                "No agent activity",
                "No agent pushed or reviewed in your repositories recently.",
            ),
            Show::People => (
                "No activity by people",
                "No person pushed or reviewed in your repositories recently.",
            ),
        }
    }
}

#[derive(Deserialize)]
struct HomeParams {
    activity: Option<String>,
    /// Carried to Explore for a visitor.
    q: Option<String>,
}

/// One button of the activity filter.
#[derive(Serialize)]
struct Seg {
    label: &'static str,
    href: &'static str,
    on: bool,
}

/// Who did what an activity row says.
#[derive(Serialize)]
struct Actor {
    /// The handle, else "unknown user".
    name: String,
    /// Shown with the agent badge only when accounts said so.
    agent: bool,
    /// The agent owner's handle.
    of: Option<String>,
}

/// One row of the activity panel.
#[derive(Serialize)]
struct ActivityRow {
    /// "14:08"; empty for an event with no time read.
    time: String,
    /// The icon's tone: `info`, `accent`, `warn` or `ok`.
    tone: &'static str,
    actor: Actor,
    /// `push`, `branch` or `merge_request`: what the row names after its verb.
    kind: &'static str,
    /// "pushed 3 revisions to", "created branch", "approved".
    verb: String,
    /// The repository's name (pushes and branches).
    repository: String,
    branch: String,
    /// The number of a push's new head.
    revision: Option<u64>,
    /// The first line of a push's newest revision.
    message: Option<String>,
    /// The merge request of a review row.
    title: String,
    href: String,
    number: i64,
    /// Said after the merge request ("ready for review").
    after: &'static str,
}

#[derive(Serialize)]
struct Activity {
    last: usize,
    seg: Vec<Seg>,
    days: Vec<Day<ActivityRow>>,
    /// The banner when one of the two reads failed.
    partial: Option<&'static str>,
    /// The page with the same filter.
    retry: &'static str,
    /// "1 row whose actor is unknown is left out. All shows it." under a filter.
    left_out: Option<String>,
    empty_title: &'static str,
    empty_detail: &'static str,
}

/// A pinned or recently pushed repository.
#[derive(Serialize)]
struct PinRow {
    name: String,
    href: String,
    description: String,
    /// "6 min ago"; none without a push heard.
    pushed: Option<String>,
    /// "4 open merge requests"; none when the count was not read.
    open: Option<String>,
    /// The Unpin form's target (`/r/<id>/unpin`).
    unpin: String,
}

#[derive(Serialize)]
struct Pins {
    /// The user's pins; else the recently pushed repositories of the first `lorehub.list` page.
    pinned: bool,
    rows: Vec<PinRow>,
}

#[derive(Serialize)]
struct HomePage {
    title: &'static str,
    user: Option<User>,
    nav: &'static str,
    /// "6 repositories" of the one `lorehub.list` page read; none when it failed.
    readable: Option<String>,
    review: Option<Panel>,
    mine: Option<Panel>,
    locks: Option<Locks>,
    /// None when both activity reads failed.
    activity: Option<Activity>,
    /// None when the pins, or with none the repositories list, could not be read.
    pins: Option<Pins>,
}

/// How long `lock` has been held at `now` ("7 h"), "under a minute" below one; empty with no time.
fn held(lock: &Lock, now: u64) -> String {
    let Some(at) = lock.locked_at.as_deref().and_then(rfc3339_ms) else {
        return String::new();
    };
    let ago = ago(at, now);
    ago.strip_suffix(" ago")
        .map_or_else(|| "under a minute".to_string(), str::to_string)
}

fn locks(page: LockPage, now: u64) -> Locks {
    let count = page.locks.len();
    let held_count = if page.next.is_empty() {
        count.to_string()
    } else {
        format!("{count}+")
    };
    let rows = page
        .locks
        .into_iter()
        .map(|lock| HeldLock {
            held: held(&lock, now),
            repository: lock_repository(&lock),
            path: lock.path,
            stale: lock.stale,
        })
        .collect();
    Locks { held: held_count, rows }
}

/// The actor of a row: its handle (else "unknown user"), labelled an agent of its owner only when accounts said so.
fn actor(kind: &str, handle: Option<&str>, of: Option<&str>) -> Actor {
    let agent = kind == ACTOR_AGENT;
    Actor {
        name: handle.filter(|h| !h.is_empty()).unwrap_or(UNKNOWN_USER).to_string(),
        agent,
        of: of.filter(|h| agent && !h.is_empty()).map(str::to_string),
    }
}

fn empty_row(time: String, tone: &'static str, actor: Actor, kind: &'static str, verb: String) -> ActivityRow {
    ActivityRow {
        time,
        tone,
        actor,
        kind,
        verb,
        repository: String::new(),
        branch: String::new(),
        revision: None,
        message: None,
        title: String::new(),
        href: String::new(),
        number: 0,
        after: "",
    }
}

/// A push or a branch of `lorehub.activity`.
fn branch_row(event: ActivityEvent, at: Option<u64>) -> ActivityRow {
    let actor = actor(
        &event.actor_kind,
        event.actor_handle.as_deref(),
        event.agent_of_handle.as_deref(),
    );
    let time = at.map(clock).unwrap_or_default();
    let (kind, verb) = match event.kind.as_str() {
        "pushed" => {
            let count = event.revision_count;
            let verb = match (count, event.revisions_truncated) {
                (count, true) => format!("pushed {count}+ revisions to"),
                (0 | 1, false) => "pushed to".to_string(),
                (count, false) => format!("pushed {count} revisions to"),
            };
            ("push", verb)
        }
        "branch_created" => ("branch", "created branch".to_string()),
        "branch_deleted" => ("branch", "deleted branch".to_string()),
        _ => ("branch", "changed branch".to_string()),
    };
    let mut row = empty_row(time, "info", actor, kind, verb);
    row.repository = shown(&event.repository_name);
    row.branch = event.branch_name;
    row.revision = event.revision_number;
    row.message = event.message.filter(|m| !m.is_empty());
    row
}

/// A merge request event of `review.activity`.
fn review_row(event: ReviewActivityEvent, at: Option<u64>) -> ActivityRow {
    let actor = actor(
        &event.actor_kind,
        Some(&event.actor_handle),
        event.agent_of_handle.as_deref(),
    );
    let time = at.map(clock).unwrap_or_default();
    let (tone, verb, after) = match (event.kind.as_str(), event.verdict.as_str()) {
        ("reviewed", "approve") => ("accent", "approved", ""),
        ("reviewed", "request_changes") => ("warn", "requested changes on", ""),
        ("reviewed", _) => ("info", "reviewed", ""),
        ("opened", _) => ("info", "opened", ""),
        ("ready", _) => ("info", "marked", "ready for review"),
        ("merged", _) => ("ok", "merged", ""),
        ("closed", _) => ("info", "closed", ""),
        ("reopened", _) => ("info", "reopened", ""),
        ("overridden", _) => ("warn", "overrode the review of", ""),
        _ => ("info", "updated", ""),
    };
    let mut row = empty_row(time, tone, actor, "merge_request", verb.to_string());
    row.href = format!(
        "/r/{}/mr/{}",
        segment(&event.repository),
        segment(&event.merge_request_id)
    );
    row.title = event.title;
    row.number = event.number;
    row.after = after;
    row
}

/// The activity panel: both reads merged newest first, the newest [`ACTIVITY_ROWS`] kept, then filtered by `show`;
/// none when both reads failed. A row with no time read sorts last.
fn activity(
    branches: Option<ActivityPage>,
    reviews: Option<ReviewActivityPage>,
    show: Show,
    now: u64,
) -> Option<Activity> {
    let partial = match (&branches, &reviews) {
        (None, None) => return None,
        (Some(_), None) => Some("Merge request activity could not be read, so only pushes and branches are shown."),
        (None, Some(_)) => Some("Push and branch activity could not be read, so only merge request activity is shown."),
        (Some(_), Some(_)) => None,
    };
    // Each row by its time in microseconds: both reads carry them, and milliseconds alone would put every push or
    // branch row of one millisecond before every merge request row of it.
    let mut rows: Vec<(Option<u64>, String, ActivityRow)> = Vec::new();
    for event in branches.into_iter().flat_map(|page| page.items) {
        let at = rfc3339_us(&event.at);
        rows.push((at, event.actor_kind.clone(), branch_row(event, at.map(|us| us / 1000))));
    }
    for event in reviews.into_iter().flat_map(|page| page.items) {
        let at = rfc3339_us(&event.at);
        rows.push((at, event.actor_kind.clone(), review_row(event, at.map(|us| us / 1000))));
    }
    // Stable: rows of one time keep their source's order.
    rows.sort_by(|(a, ..), (b, ..)| b.cmp(a));
    rows.truncate(ACTIVITY_ROWS);
    let unknown = rows
        .iter()
        .filter(|(_, kind, _)| kind != ACTOR_AGENT && kind != ACTOR_PERSON)
        .count();
    let left_out = (show != Show::All && unknown > 0).then(|| match unknown {
        1 => "1 row whose actor is unknown is left out. All shows it.".to_string(),
        n => format!("{n} rows whose actor is unknown are left out. All shows them."),
    });
    let kept = rows.into_iter().filter(|(_, kind, _)| show.keeps(kind));
    let days = days(kept.map(|(at, _, row)| (at.map(|us| day_label(us / 1000, now)).unwrap_or_default(), row)));
    let seg = Show::EACH
        .iter()
        .map(|&each| Seg {
            label: each.label(),
            href: each.href(),
            on: each == show,
        })
        .collect();
    let (empty_title, empty_detail) = show.empty();
    Some(Activity {
        last: ACTIVITY_ROWS,
        seg,
        days,
        partial,
        retry: show.href(),
        left_out,
        empty_title,
        empty_detail,
    })
}

/// Unix microseconds of an RFC3339 UTC time of the shape [`rfc3339_ms`] reads; digits past the sixth are dropped.
fn rfc3339_us(text: &str) -> Option<u64> {
    let ms = rfc3339_ms(text)?;
    // rfc3339_ms checked the shape: any fraction is digits between the seconds and the closing Z.
    let fraction = text[19..text.len() - 1].strip_prefix('.').unwrap_or("");
    let micros: u64 = format!("{fraction:0<6}")[3..6].parse().ok()?;
    Some(ms * 1000 + micros)
}

/// The pinned panel's repositories: the pins, else the first list page's repositories by last push (newest first, then
/// by name), [`ROWS`] at most.
fn pinned_or_pushed(
    pins: Vec<ListedRepository>,
    first: Option<&[ListedRepository]>,
) -> Option<(bool, Vec<ListedRepository>)> {
    if !pins.is_empty() {
        return Some((true, pins));
    }
    let mut pushed: Vec<(Option<u64>, ListedRepository)> = first?
        .iter()
        .map(|r| (r.last_push_at.as_deref().and_then(rfc3339_us), r.clone()))
        .collect();
    pushed.sort_by(|(a_at, a), (b_at, b)| b_at.cmp(a_at).then_with(|| a.name.cmp(&b.name)));
    Some((false, pushed.into_iter().take(ROWS as usize).map(|(_, r)| r).collect()))
}

fn pin_row(repository: &ListedRepository, open: &HashMap<String, i64>, now: u64) -> PinRow {
    let hex = repository.id.hex();
    PinRow {
        name: shown(&repository.name),
        href: format!("/r/{hex}"),
        unpin: format!("/r/{hex}/unpin"),
        description: repository.description.clone().unwrap_or_default(),
        pushed: repository
            .last_push_at
            .as_deref()
            .and_then(rfc3339_ms)
            .map(|at| ago(at, now)),
        open: open
            .get(&hex)
            .map(|&n| format!("{n} open merge request{}", if n == 1 { "" } else { "s" })),
    }
}

async fn home(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    params: Result<Query<HomeParams>, QueryRejection>,
) -> Response {
    // A query that does not parse shows All: the home always renders.
    let (shown_to, q) = params.map_or((None, None), |Query(params)| (params.activity, params.q));
    let Some(session) = session else {
        return crate::explore_pages::visitor_redirect(q.as_deref());
    };
    let show = Show::asked(shown_to.as_deref());
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let me = session.user_id.as_str();
    // Both panels draw reviewer columns, so both lists carry each row's review state.
    let asked = ListFilter {
        state: "open",
        reviewer_id: me,
        with_review_state: true,
        ..ListFilter::default()
    };
    let mine = ListFilter {
        state: "open",
        author_id: me,
        with_review_state: true,
        ..ListFilter::default()
    };
    let limit = ACTIVITY_ROWS as u32;
    let (asked, mine, held, first, user, branch_events, review_events, pins) = tokio::join!(
        review.list(&asked, "", ROWS),
        review.list(&mine, "", ROWS),
        portal.gateway.my_locks(&token, "", ROWS),
        portal.gateway.first_repositories(&token),
        signed_in(&portal, Some(&session)),
        portal.gateway.activity(&token, "", limit),
        review.activity("", i64::from(limit)),
        portal.gateway.pinned(&token),
    );
    let whose = |what: &str| format!("the {what} of {}'s home", session.user_id);
    let read = |what: &str, listed: Result<MergeRequestPage, _>| match listed {
        Ok(listed) => Some(listed),
        Err(error) => {
            read_budget::failed(&format!("the {what} panel of {}'s home", session.user_id), &error);
            None
        }
    };
    let (asked, mine) = (read("review requested", asked), read("open merge requests", mine));
    let (first, names) = match first {
        Ok((repositories, more)) => {
            let names = repositories.iter().map(|r| (r.id.hex(), r.name.clone())).collect();
            (Some(repositories), Ok((names, more)))
        }
        Err(error) => (None, Err(error)),
    };
    let (mut names, readable) = readable(names, &format!("{}'s home", session.user_id));
    let branch_events = branch_events
        .map_err(|error| read_budget::failed(&whose("push and branch activity"), &error))
        .ok();
    let review_events = review_events
        .map_err(|error| read_budget::failed(&whose("merge request activity"), &error))
        .ok();
    let shown_pins = match pins {
        Ok(pins) => pinned_or_pushed(pins, first.as_deref()),
        Err(error) => {
            read_budget::failed(&whose("pinned repositories"), &error);
            None
        }
    };
    let pin_ids: Vec<String> = shown_pins
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|r| r.id.hex()))
        .collect();
    let listed = || asked.iter().chain(mine.iter()).flat_map(|listed| &listed.items);
    let named = names.complete(&portal, &session, listed().map(|mr| mr.repository.as_str()));
    let ((), branches, open) = tokio::join!(
        named,
        names_by_repository(&portal, &session, ends_of(listed())),
        open_counts(&portal, Some(&session), &pin_ids),
    );
    let branch = |repository: &str, id: &str| name_in(branches.get(repository).map(|named| &named.names), id);
    let now = now_ms();
    // A row's review state is found by its merge request id; a row the list sent none for keeps empty columns.
    let panel = |listed: MergeRequestPage, except: Option<&str>| {
        let states: HashMap<&str, _> = listed
            .review_states
            .iter()
            .map(|state| (state.merge_request_id.as_str(), state))
            .collect();
        let rows = listed.items.iter().map(|mr| {
            let shown = row(mr, Some(names.name_of(&mr.repository)), &branch, now);
            match states.get(mr.id.as_str()) {
                Some(state) => with_review_state(shown, state, except),
                None => shown,
            }
        });
        Panel {
            open: listed.counts.open,
            rows: rows.collect(),
        }
    };
    let locks = match held {
        Ok(held) => Some(locks(held, now)),
        Err(error) => {
            read_budget::failed(&format!("the locks of {}'s home", session.user_id), &error);
            None
        }
    };
    let pins = shown_pins.map(|(pinned, rows)| Pins {
        pinned,
        rows: rows.iter().map(|r| pin_row(r, &open, now)).collect(),
    });
    let model = HomePage {
        title: "Home",
        user,
        nav: "home",
        readable,
        // "Other reviewers": the caller is the reviewer the panel is asked of.
        review: asked.map(|listed| panel(listed, Some(me))),
        mine: mine.map(|listed| panel(listed, None)),
        locks,
        activity: activity(branch_events, review_events, show, now),
        pins,
    };
    page(&portal, "home.html", &model)
}

#[cfg(test)]
#[path = "home_pages_tests.rs"]
mod tests;
