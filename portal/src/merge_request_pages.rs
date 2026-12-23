//! A merge request's Conversation page, `GET /r/{id}/mr/{mr}` (open to a visitor without a session on a public repository,
//! who sees no form). Its forms are [`crate::merge_request_forms`]'s (`POST /r/{id}/mr/{mr}/comment`, a comment or, with
//! `thread_root`, a reply, `resolve`, `close`, `reopen`, `ready`, `reviewers`, `edit` and `delete-source-branch`) and
//! [`crate::merge_request_review`]'s (the review and the draft comments). A merged or closed request still takes a reply
//! and a resolve. A form checks the session's CSRF token before any call and sends its op once. An op that took it
//! answers 303 to the page (its cursor kept), so a reload reads the page and never sends the op again; a refusal is the
//! page read again with the op's refusal as a banner over the values sent.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};
use tonic::codegen::Bytes;

use crate::branch_names::Ends;
use crate::browse_pages::{failed, now_ms, open, page, signed_in, COUNT_BUDGET};
use crate::checks;
use crate::gateway::review::{MergeRequest, MergeRequestView, ReviewComment, Reviewer, TimelineEvent};
use crate::gateway::OpError;
use crate::lore::browse::{self, BrowseError, Repo};
use crate::lore::history::Count;
use crate::lore::RepositoryId;
use crate::manage_pages::Banner;
use crate::merge_action::{Situation, MERGE_DIALOG};
use crate::merge_box::{self, MergeBox, Reads};
use crate::merge_request_drafts::{self, Card, Drafts, Drawn, Pop};
use crate::merge_request_files::{compare, diff_pair};
use crate::merge_request_panel::{head_revision, read_implements, HeadRevision, Implements};
use crate::merge_request_revisions::source_history;
use crate::merge_request_timeline::{read_timeline, timeline_row, Source, TimelineRow};
use crate::pages::{ago, encode_path, rfc3339_ms};
use crate::pages_diff::{binary_view, BinaryView};
use crate::pages_history::{hex, DIFF_CAP_LABEL};
use crate::read_budget;
use crate::repository_names::{self, Names, UNKNOWN_REPOSITORY};
use crate::session::Session;
use crate::source_branch::{self, Notice, Segment};
use crate::views::{initials, User, UNKNOWN_USER};
use crate::{markdown, merge_request_forms, merge_request_review, Portal};

pub(crate) use crate::merge_request_forms::{checked, comma_list, refusal, sentence, Kept};
#[cfg(test)]
use crate::merge_request_threads::shown_comment;
pub(crate) use crate::merge_request_threads::{read_only_threads, threads, Comment, Thread};

/// Comments per page.
const PAGE: u32 = 50;
/// `GET /r/{id}/mr/{mr}`, which a visitor without a session may read.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/{mr}", get(view))
}

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .merge(merge_request_forms::routes())
        .merge(merge_request_review::routes())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PageParams {
    cursor: String,
    /// The draft form that redirected here ([`merge_request_drafts::done`]).
    done: String,
    /// The dialog to render open ([`crate::confirm_dialog`]).
    confirm: String,
}

/// The dialog that confirms the delete of the source branch, and `?confirm=` naming it.
const DELETE_DIALOG: &str = "delete-source";

/// How long the page waits for what the Merge button needs.
const BUTTON_BUDGET: Duration = Duration::from_secs(3);

/// What the Merge button needs of the signed-in user and the repository, none where not read.
#[derive(Clone, Copy, Default)]
struct Merger {
    writes: bool,
    cleanup: Option<bool>,
}

/// Reads [`Merger`] for `view`; nothing for a merge request no button could merge.
async fn merger(
    portal: &Portal,
    session: Option<&Session>,
    repository: RepositoryId,
    view: &MergeRequestView,
) -> Merger {
    let Some(session) = session else {
        return Merger::default();
    };
    if view.merge_request.state != "open" || !view.merge_allowed || view.running_merge.is_some() {
        return Merger::default();
    }
    let what = format!("who may merge merge request {}", view.merge_request.id);
    let writes = read_budget::within(BUTTON_BUDGET, &what, async {
        let listed = browse::repositories(portal, Some(session)).await?.listing.entries;
        Ok::<_, BrowseError>(listed.iter().any(|r| r.id == repository && r.writes()))
    })
    .await;
    let writes = writes == Some(true);
    if !writes {
        return Merger::default();
    }
    let token = token(session).await;
    let what = format!("the branch cleanup rule for merge request {}", view.merge_request.id);
    let cleanup = read_budget::within(BUTTON_BUDGET, &what, async {
        let rules = portal.gateway.review(&token).rules(&repository.hex()).await?;
        Ok::<_, OpError>(rules.branch_cleanup.map(|cleanup| cleanup.enabled))
    })
    .await;
    Merger {
        writes,
        cleanup: cleanup.flatten(),
    }
}

/// The source branch of a merged merge request as the foot of its merge box says it.
#[derive(Serialize)]
struct Cleanup {
    /// The caller may delete the branch now: the foot has the button and the page its dialog.
    offer: bool,
    foot: Vec<Segment>,
    name: String,
    /// The branch id, and the head the dialog names.
    id: String,
    head: String,
    number: i64,
    stays: Vec<Segment>,
}

/// What every page of a merge request shows over its tabs.
#[derive(Serialize)]
pub(crate) struct Head {
    /// The merge request's number, shown as `!number`.
    number: i64,
    title: String,
    badge: &'static str,
    state: String,
    author: String,
    initials: String,
    source: String,
    target: String,
    opened: String,
    description: String,
    labels: Vec<String>,
    comments: i64,
    /// The merge request is open and its source branch was deleted.
    source_deleted: bool,
}

#[derive(Serialize)]
pub(crate) struct ReviewerRow {
    pub(crate) handle: String,
    initials: String,
    /// `approved`, `changes` or `pending`.
    pub(crate) class: &'static str,
    pub(crate) label: &'static str,
    /// Approved, but at an older revision than the source head.
    stale: bool,
    rounds: i64,
    /// `<agent type> · <model>` of the latest verdict; none without provenance.
    by: Option<String>,
}

#[derive(Serialize)]
struct Person {
    handle: String,
    initials: String,
}

/// The forms the caller may use.
#[derive(Serialize)]
pub(crate) struct May {
    edit: bool,
    ready: bool,
    close: bool,
    reopen: bool,
    /// Open a new thread.
    comment: bool,
    /// Answer and resolve a thread that is there, in every state.
    reply: bool,
}

/// What the page counts of the merge request beside its comments, each none when its read failed or missed
/// [`COUNT_BUDGET`], so the page leaves it out, never shows a wrong number.
#[derive(Default)]
struct Counts {
    /// The source's revisions back to its fork point from the target branch: "18", or "100+" past one history page;
    /// none without a fork point.
    revisions: Option<String>,
    /// The changed files the Files changed tab lists: "9", or "1,000+" past the diff's cap.
    files: Option<String>,
    /// The asset files' binary totals; none with no asset file, or when a changed file was not read.
    binary: Option<BinaryView>,
    /// The source head's revision number and short signature, linked to its page.
    head_revision: Option<HeadRevision>,
}

#[derive(Serialize)]
struct ConversationPage {
    title: String,
    user: Option<User>,
    repo_name: String,
    repo_href: String,
    href: String,
    cursor: String,
    head: Head,
    tab: &'static str,
    /// The tab counts and the Details lines; see [`Counts`].
    files_count: Option<String>,
    revisions_count: Option<String>,
    /// The head's "18 revisions"; none when the revisions were not counted.
    revisions_text: Option<String>,
    binary: Option<BinaryView>,
    head_revision: Option<HeadRevision>,
    implements: Option<Implements>,
    threads: Vec<Thread>,
    timeline: Vec<TimelineRow>,
    later: Option<String>,
    first: Option<String>,
    /// The page as it is, its comment page kept: the review popover's Cancel, which reloads it with no popover open.
    cancel: String,
    reviewers: Vec<ReviewerRow>,
    approvals: String,
    participants: Vec<Person>,
    may: May,
    merge: MergeBox,
    /// The statuses of the source head; none when the gateway answers without checks.
    checks: Option<checks::Panel>,
    banner: Option<Banner>,
    /// A refused delete or reopen.
    notice: Option<Notice>,
    /// The foot of a merged request.
    cleanup: Option<Cleanup>,
    comment: String,
    review_body: String,
    /// The Review popover; none where the caller has none.
    pop: Option<Pop>,
    /// The caller may add drafts here: the reply forms have both buttons.
    drafting: bool,
    /// The drafts of a merged or closed request, listed to be deleted.
    pending: Vec<Card>,
    /// The drafts could not be read.
    drafts_unreadable: bool,
    /// Text whose form the page no longer draws.
    lost: Option<String>,
    reviewers_text: String,
    edit_title: String,
    edit_description: String,
    open: &'static str,
}

pub(crate) async fn token(session: &Session) -> String {
    session.login.lock().await.access_token.clone()
}

/// The page a form or a link names: repository `id` as the URL wrote it, merge request `mr` and the comment page.
pub(crate) struct Shown<'a> {
    pub(crate) id: &'a str,
    pub(crate) mr: &'a str,
    pub(crate) cursor: &'a str,
}

/// How long ago the RFC3339 `text` was; "—" for none.
pub(crate) fn when(text: &str, now: u64) -> String {
    rfc3339_ms(text).map_or_else(|| "—".to_string(), |ms| ago(ms, now))
}

/// The head of merge request `mr` of the repository at `repo_href`.
pub(crate) fn head(mr: &MergeRequest, ends: &Ends, repo_href: &str, now: u64) -> Head {
    let (badge, state) = badge(mr);
    Head {
        number: mr.number,
        title: mr.title.clone(),
        badge,
        state,
        author: named(&mr.author_handle),
        initials: initials(&mr.author_handle),
        source: ends.source_name(mr),
        target: ends.target_name(),
        opened: when(&mr.created_at, now),
        description: markdown::render(&mr.description, repo_href, "", ""),
        labels: mr.labels.clone(),
        comments: mr.comment_count,
        source_deleted: mr.state == "open" && !mr.source_deleted_at.is_empty(),
    }
}

/// `handle`, or [`UNKNOWN_USER`] for the empty handle of an account review no longer names.
pub(crate) fn named(handle: &str) -> String {
    if handle.is_empty() {
        UNKNOWN_USER.to_string()
    } else {
        handle.to_string()
    }
}

fn badge(mr: &MergeRequest) -> (&'static str, String) {
    match mr.state.as_str() {
        "merged" => ("ok", "merged".to_string()),
        "closed" => ("err", "closed".to_string()),
        "open" if mr.draft => ("plain", "draft".to_string()),
        "open" => ("info", "open".to_string()),
        other => ("plain", other.to_string()),
    }
}

/// The "by" text `<agent type> · <model>`: a missing part is left out, none when both are empty.
pub(crate) fn by(agent_type: &str, model: &str) -> Option<String> {
    let parts: Vec<&str> = [agent_type.trim(), model.trim()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The badge of `reviewer`'s verdict: its class and label, an approval of an older revision counted as pending.
pub(crate) fn reviewer_row(reviewer: &Reviewer) -> ReviewerRow {
    let (class, label) = match reviewer.state.as_str() {
        "approved" if !reviewer.current => ("pending", "Approved an older revision"),
        "approved" => ("approved", "Approved"),
        "changes_requested" => ("changes", "Changes requested"),
        _ => ("pending", "Pending"),
    };
    ReviewerRow {
        handle: named(&reviewer.handle),
        initials: initials(&reviewer.handle),
        class,
        label,
        stale: reviewer.state == "approved" && !reviewer.current,
        rounds: reviewer.rounds,
        by: by(&reviewer.agent_type, &reviewer.model),
    }
}

/// The author, then each other comment author of this page, each once.
fn participants(mr: &MergeRequest, comments: &[ReviewComment]) -> Vec<Person> {
    let mut handles: Vec<&str> = vec![mr.author_handle.as_str()];
    for comment in comments {
        if !handles.contains(&comment.author_handle.as_str()) {
            handles.push(&comment.author_handle);
        }
    }
    handles
        .into_iter()
        .filter(|h| !h.is_empty())
        .map(|h| Person {
            handle: h.to_string(),
            initials: initials(h),
        })
        .collect()
}

pub(crate) fn query_value(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// What one read of the page holds.
struct Input<'a> {
    /// The session that may write here: none for a visitor, or a user who reads the repository publicly.
    session: Option<&'a Session>,
    user: Option<User>,
    repo_name: String,
    repo_href: String,
    cursor: &'a str,
    view: MergeRequestView,
    ends: Ends,
    reads: Option<Reads>,
    counts: Counts,
    implements: Option<Implements>,
    timeline: Vec<TimelineEvent>,
    kept: Kept,
    banner: Option<Banner>,
    /// The caller may delete the source branch of this merged request now ([`deletable`]).
    deletable: bool,
    drafts: Drafts,
    merger: Merger,
    now: u64,
}

fn conversation(input: Input<'_>) -> ConversationPage {
    let Input {
        session,
        user,
        repo_name,
        repo_href,
        cursor,
        view,
        ends,
        reads,
        counts,
        implements,
        timeline,
        kept,
        banner,
        deletable,
        drafts,
        merger,
        now,
    } = input;
    let mut view = view;
    // Review names no rule in a public answer; a page for nobody signed in here shows none either.
    if session.is_none() {
        view.code_owners.rules.clear();
    }
    let mr = &view.merge_request;
    let href = format!("{repo_href}/mr/{}", encode_path(&mr.id));
    let mut may = may(mr, session);
    may.close &= view.running_merge.is_none();
    let hands_back = kept.hands_back();
    let drawn = Drawn {
        mr,
        comments: &view.comments,
        user: user.as_ref(),
        repo_href: &repo_href,
        now,
        typed: &kept.typed,
    };
    let cards = drawn.cards(drafts.held());
    let (rows, pending) = if mr.state == "open" {
        (cards, Vec::new())
    } else {
        (Vec::new(), cards)
    };
    let pop = session.and_then(|session| {
        let author = mr.author_id.eq_ignore_ascii_case(&session.user_id);
        merge_request_drafts::pop(mr, author, &drafts, rows, &kept.typed)
    });
    let head = head(mr, &ends, &repo_href, now);
    let threads = threads(&view.comments, may.reply, &kept, &repo_href, now);
    let source = Source {
        name: ends.source_name(mr),
        id: &mr.source_branch,
        head: &mr.source_head,
    };
    let timeline = timeline
        .iter()
        .map(|ev| timeline_row(ev, &source, &repo_href, now))
        .collect();
    let notice = kept
        .refused_delete
        .as_ref()
        .map(|answer| source_branch::refused(answer, &source.name, &mr.source_head).1)
        .or_else(|| kept.source_gone.then(|| reopen_refused(&source)))
        .or_else(|| {
            let answer = kept.owners_asked.as_ref()?;
            Some(merge_box::asked_notice(answer, view.code_owners.awaited))
        });
    let cleanup = (mr.state == "merged").then(|| cleanup(mr, &source.name, deletable));
    let later = (!view.next_cursor.is_empty()).then(|| format!("{href}?cursor={}", query_value(&view.next_cursor)));
    let first = (!cursor.is_empty()).then(|| href.clone());
    let cancel = if cursor.is_empty() {
        href.clone()
    } else {
        format!("{href}?cursor={}", query_value(cursor))
    };
    let approvals = match view.approvals {
        1 => "1 approval".to_string(),
        n => format!("{n} approvals"),
    };
    let current = view
        .reviewers
        .iter()
        .map(|r| r.handle.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let (edit_title, edit_description) = kept.edit.unwrap_or_else(|| (mr.title.clone(), mr.description.clone()));
    // Signed out, or reading publicly, the rows hold no description, address or reporter. What the repository requires
    // holds nothing of a merged or closed request.
    let checks = (view.required_checks.is_some() || view.statuses.is_some()).then(|| {
        let required = view.required_checks.as_deref().filter(|_| mr.state == "open");
        checks::Panel::of(
            "head",
            view.statuses.as_deref().unwrap_or_default(),
            required.unwrap_or_default(),
            session.is_none(),
            now,
        )
    });
    let gate = merge_box::Gate::of(&view);
    let mut merge = merge_box::merge_box(
        mr,
        &ends,
        &view.reviewers,
        &gate,
        &approvals,
        reads,
        &repo_href,
        |text| when(text, now),
    );
    let author = session.is_some_and(|session| mr.author_id.eq_ignore_ascii_case(&session.user_id));
    merge.owners.seen_by(session.is_some(), author);
    let ago_of = |text: &str| when(text, now);
    merge.action = Situation {
        mr,
        ends: &ends,
        kind: merge.kind,
        running: view.running_merge.as_ref(),
        last: view.last_refusal.as_ref(),
        outcome: kept.merge.as_ref(),
        merge_allowed: view.merge_allowed,
        viewer: session.map(|session| session.handle.as_str()),
        writes: merger.writes,
        cleanup: merger.cleanup,
        overridden: merge_box::Gate::of(&view).overridden(),
        when: &ago_of,
    }
    .action();
    if let Some(action) = &mut merge.action {
        action.page = if cursor.is_empty() {
            href.clone()
        } else {
            format!("{href}?cursor={}", query_value(cursor))
        };
        // A page holding typed text is never read again on its own.
        action.live &= !hands_back;
    }
    ConversationPage {
        title: mr.title.clone(),
        user,
        repo_name,
        cursor: cursor.to_string(),
        head,
        tab: "conversation",
        files_count: counts.files,
        revisions_text: revisions_text(counts.revisions.as_deref()),
        revisions_count: counts.revisions,
        binary: counts.binary,
        head_revision: counts.head_revision,
        implements,
        threads,
        timeline,
        later,
        first,
        cancel,
        reviewers: view.reviewers.iter().map(reviewer_row).collect(),
        approvals,
        participants: participants(mr, &view.comments),
        may,
        merge,
        checks,
        banner,
        notice,
        cleanup,
        comment: kept.comment,
        review_body: kept.typed.body,
        drafting: mr.state == "open" && !matches!(drafts, Drafts::Absent),
        drafts_unreadable: drafts.unreadable(),
        lost: kept.typed.lost,
        pop,
        pending,
        reviewers_text: kept.reviewers.unwrap_or(current),
        edit_title,
        edit_description,
        open: if kept.typed.open.is_empty() {
            kept.open
        } else {
            kept.typed.open
        },
        repo_href,
        href,
    }
}

/// The forms the caller of `session` may use on merge request `mr`: the author edits an open one and marks a draft
/// ready; without a session that may write, none. The Review popover is [`merge_request_drafts::pop`]'s.
pub(crate) fn may(mr: &MergeRequest, session: Option<&Session>) -> May {
    let Some(session) = session else {
        return May {
            edit: false,
            ready: false,
            close: false,
            reopen: false,
            comment: false,
            reply: false,
        };
    };
    let open = mr.state == "open";
    let author = mr.author_id.eq_ignore_ascii_case(&session.user_id);
    May {
        edit: author && open,
        ready: author && open && mr.draft,
        close: open,
        // Refused by review without its source branch.
        reopen: mr.state == "closed" && mr.source_deleted_at.is_empty(),
        comment: open,
        reply: true,
    }
}

/// The banner of a reopen review refused because the source branch is gone.
fn reopen_refused(source: &Source<'_>) -> Notice {
    let mut text = vec![
        source_branch::plain("Not reopened: the source branch "),
        source_branch::branch(&source.name),
        source_branch::plain(" no longer exists."),
    ];
    if let Some(command) = source_branch::restore_command(&source.name, source.id) {
        text.extend([
            source_branch::plain(" Bring it back first: "),
            source_branch::mono(command),
            source_branch::plain(format!(". {}", source_branch::ANOTHER_BRANCH)),
        ]);
    }
    Notice { class: "err", text }
}

/// The foot of merged request `mr`, whose source branch is shown as `name`: that it is deleted, the delete the caller
/// may ask for, or nothing.
fn cleanup(mr: &MergeRequest, name: &str, deletable: bool) -> Cleanup {
    let stays = source_branch::history_stays(name, &mr.source_branch);
    let foot = if !mr.source_deleted_at.is_empty() {
        let mut foot = vec![source_branch::plain("Source branch deleted. ")];
        foot.extend(source_branch::history_stays(name, &mr.source_branch));
        foot
    } else if deletable {
        let mut foot = vec![
            source_branch::branch(name),
            source_branch::plain(" is still at the merged revision. "),
        ];
        foot.extend(source_branch::history_stays(name, &mr.source_branch));
        foot
    } else {
        // The box's head already says what was merged into.
        Vec::new()
    };
    Cleanup {
        offer: deletable,
        foot,
        name: name.to_string(),
        id: mr.source_branch.clone(),
        head: source_branch::rev(&mr.source_head),
        number: mr.number,
        stays,
    }
}

/// Whether the caller of `session` may delete the source branch of `mr` now: merged, still at the merged revision, not
/// the default branch, `write` on the repository and no open merge request using it. False when a read fails, or from a
/// gateway without the ops, so the page offers nothing it cannot know.
async fn deletable(
    portal: &Portal,
    session: &Session,
    repository: RepositoryId,
    mr: &MergeRequest,
    ends: &Ends,
) -> bool {
    let Some(source) = &ends.source else {
        return false;
    };
    if mr.state != "merged"
        || !mr.source_deleted_at.is_empty()
        || !hex(&source.latest).eq_ignore_ascii_case(&mr.source_head)
    {
        return false;
    }
    let hex = repository.hex();
    let read = async {
        let opened = open(portal, Some(session), &hex).await?;
        if !opened.writes() || opened.repo.opened_publicly() || source.id == opened.default_branch.id {
            return Ok(false);
        }
        let token = token(session).await;
        let merged = portal
            .gateway
            .review(&token)
            .merged_by_source(&hex, std::slice::from_ref(&mr.source_branch))
            .await?;
        Ok::<_, BrowseError>(merged.iter().any(|m| m.branch == mr.source_branch && m.in_use_by == 0))
    };
    let what = format!("whether the source branch of merge request {} may be deleted", mr.id);
    read_budget::within(COUNT_BUDGET, &what, read).await.unwrap_or(false)
}

/// The Files changed tab's count of `count` changed files, `cut` when the diff stopped at its cap: "9", or "1,000+".
pub(crate) fn files_label(count: usize, cut: bool) -> String {
    if cut {
        format!("{DIFF_CAP_LABEL}+")
    } else {
        count.to_string()
    }
}

/// The head's "18 revisions" of the revision count `count`; none when the revisions were not counted.
pub(crate) fn revisions_text(count: Option<&str>) -> Option<String> {
    count.map(|count| {
        if count == "1" {
            "1 revision".to_string()
        } else {
            format!("{count} revisions")
        }
    })
}

/// What `read` answers by `deadline`; none, marking the page partial as the `what` of merge request `id`
/// ([`read_budget::by`]), when it failed or missed it.
pub(crate) async fn counted<T>(
    deadline: tokio::time::Instant,
    what: &str,
    id: &str,
    read: impl Future<Output = Result<T, BrowseError>>,
) -> Option<T> {
    read_budget::by(deadline, &format!("the {what} of merge request {id}"), read).await
}

/// The revisions of merge request `id` with its branches `ends` from `source` back to the fork point `fork`, read by
/// `deadline` in one history read: "18", or "100+" past one history page; none without a fork point.
pub(crate) async fn revision_count(
    repo: &Repo<'_>,
    ends: &Ends,
    fork: Option<Bytes>,
    source: Bytes,
    deadline: tokio::time::Instant,
    id: &str,
) -> Option<String> {
    let fork = fork?;
    let history = counted(
        deadline,
        "revisions",
        id,
        source_history(repo, ends.source.as_ref(), source, Some(fork)),
    )
    .await?;
    Some(
        Count {
            revisions: history.revisions.len(),
            more: history.more,
        }
        .label(),
    )
}

/// Merge request `mr` with comment page `cursor` as a page of repository `id` (as the URL wrote it) reads it.
pub(crate) struct Read {
    pub(crate) repository: RepositoryId,
    /// The user's token, or none when the repository was opened publicly: the review reads are the public ops.
    pub(crate) bearer: Option<String>,
    pub(crate) view: MergeRequestView,
    pub(crate) repo_name: String,
    pub(crate) ends: Ends,
}

/// Reads what [`Read`] holds; the page to answer instead (boxed: a response is large) when there is none. A repository id that is not one, or a
/// merge request of another repository, is the not-found page. The repository opens first: opened with the anonymous
/// client's token (no session, or one with no grant there) the merge request is read with the public ops, and for a
/// visitor a repository that does not open is the page of that failure.
pub(crate) async fn read_merge_request(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    mr: &str,
    cursor: &str,
) -> Result<Read, Box<Response>> {
    let Some(repository) = RepositoryId::parse(id) else {
        tracing::warn!("the repository id {id:?} in the URL is not a repository id");
        return Err(Box::new(failed(portal, session, &BrowseError::NotFound).await));
    };
    let hex = repository.hex();
    let opened = Repo::open(portal, session, repository, Instant::now()).await;
    let bearer = match (session, &opened) {
        (None, Err(error)) => return Err(Box::new(failed(portal, None, error).await)),
        (Some(_), Ok(repo)) if repo.opened_publicly() => None,
        (Some(session), _) => Some(token(session).await),
        (None, Ok(_)) => None,
    };
    let review = portal.gateway.review_as(bearer.as_deref());
    let name = async {
        match (bearer.as_deref(), session, &opened) {
            (Some(token), Some(session), _) => match portal.gateway.repository_names(token).await {
                Ok((by_id, _)) => {
                    let mut names = Names { by_id, failed: false };
                    names.complete(portal, session, [hex.as_str()]).await;
                    names.name_of(&hex)
                }
                Err(error) => {
                    read_budget::failed("the repository name", &error);
                    UNKNOWN_REPOSITORY.to_string()
                }
            },
            (_, _, Ok(repo)) => match repo.record().await {
                Ok(record) => repository_names::shown(&record.name),
                Err(error) => {
                    read_budget::failed("the repository name", &error);
                    UNKNOWN_REPOSITORY.to_string()
                }
            },
            _ => UNKNOWN_REPOSITORY.to_string(),
        }
    };
    let (view, repo_name) = tokio::join!(review.get(mr, cursor, PAGE), name);
    let view = match view {
        Ok(view) if view.merge_request.repository.eq_ignore_ascii_case(&hex) => view,
        Ok(view) => {
            tracing::warn!(
                "merge request {mr} is in repository {}, not {hex}",
                view.merge_request.repository
            );
            return Err(Box::new(failed(portal, session, &BrowseError::NotFound).await));
        }
        // A cursor the URL carries that review.get refuses names no page.
        Err(OpError::Invalid(reason)) => {
            tracing::warn!("review.get of {mr} refused: {reason}");
            return Err(Box::new(failed(portal, session, &BrowseError::NotFound).await));
        }
        Err(error) => return Err(Box::new(failed(portal, session, &BrowseError::from(error)).await)),
    };
    let ends = Ends::read(portal, session, repository, &view.merge_request).await;
    Ok(Read {
        repository,
        bearer,
        view,
        repo_name,
        ends,
    })
}

/// The counts of `mr` with its branches `ends`, read together within [`COUNT_BUDGET`]: one history read from the
/// source head back to the fork point, and the files diff the Files changed tab shows (the same [`diff_pair`]) with the
/// content of its first files, whose sizes alone make the binary totals.
async fn counts(
    portal: &Portal,
    session: Option<&Session>,
    repository: RepositoryId,
    mr: &MergeRequest,
    ends: &Ends,
) -> Counts {
    let deadline = tokio::time::Instant::now() + COUNT_BUDGET;
    let read = async {
        let pair = diff_pair(mr, ends)?;
        let repo = Repo::open(portal, session, repository, Instant::now()).await?;
        let fork = pair.forked.then(|| pair.base.clone());
        let source = pair.source.clone();
        let revisions = revision_count(&repo, ends, fork, source, deadline, &mr.id);
        let files = async {
            let compared = counted(deadline, "files", &mr.id, compare(&repo, pair, 0, deadline)).await;
            compared.map_or((None, None), |compared| {
                let (count, cut, binary) = compared.totals();
                (Some(files_label(count, cut)), binary_view(binary))
            })
        };
        let repo_href = format!("/r/{}", repository.hex());
        let head_revision = head_revision(&repo, mr, &repo_href, deadline);
        let (revisions, (files, binary), head_revision) = tokio::join!(revisions, files, head_revision);
        Ok::<_, BrowseError>(Counts {
            revisions,
            files,
            binary,
            head_revision,
        })
    };
    read_budget::by(deadline, &format!("the counts of merge request {}", mr.id), read)
        .await
        .unwrap_or_default()
}

/// The page `at` names, read again, with `status`. Boxed: its reads make a future too large to nest in each form
/// handler's, which overflows the stack.
pub(crate) async fn render(
    portal: &Portal,
    session: Option<&Session>,
    at: &Shown<'_>,
    kept: Kept,
    banner: Option<Banner>,
    status: StatusCode,
) -> Response {
    Box::pin(render_page(portal, session, at, kept, banner, status)).await
}

async fn render_page(
    portal: &Portal,
    session: Option<&Session>,
    at: &Shown<'_>,
    kept: Kept,
    banner: Option<Banner>,
    status: StatusCode,
) -> Response {
    let Read {
        repository,
        bearer,
        view,
        repo_name,
        ends,
    } = match read_merge_request(portal, session, at.id, at.mr, at.cursor).await {
        Ok(read) => read,
        Err(response) => return *response,
    };
    let hex = repository.hex();
    let repo_href = format!("/r/{hex}");
    let writer = session.filter(|_| bearer.is_some());
    let deletable = async {
        match writer {
            // Boxed: it opens the repository, and inlined into a refused form's handler that overflows the stack.
            Some(session) => Box::pin(deletable(portal, session, repository, &view.merge_request, &ends)).await,
            None => false,
        }
    };
    let (reads, counts, timeline, implements, deletable, drafts, merger) = tokio::join!(
        merge_box::read(
            portal,
            session,
            bearer.as_deref(),
            repository,
            &view.merge_request,
            &ends
        ),
        counts(portal, session, repository, &view.merge_request, &ends),
        read_timeline(portal, bearer.as_deref(), &view.merge_request.id),
        read_implements(portal, bearer.as_deref(), &hex, &repo_href, &view.merge_request.id),
        deletable,
        merge_request_drafts::read(portal, writer.and(bearer.as_deref()), &view.merge_request.id),
        Box::pin(merger(portal, writer, repository, &view)),
    );
    let model = conversation(Input {
        session: session.filter(|_| bearer.is_some()),
        user: signed_in(portal, session).await,
        repo_name,
        repo_href: format!("/r/{hex}"),
        cursor: at.cursor,
        view,
        ends,
        reads,
        counts,
        implements,
        timeline,
        kept,
        banner,
        deletable,
        drafts,
        merger,
        now: now_ms(),
    });
    let mut response = page(portal, "merge-request.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, mr)): Path<(String, String)>,
    params: Result<Query<PageParams>, QueryRejection>,
) -> Response {
    let params = params.map(|Query(params)| params).unwrap_or_default();
    let cursor = params.cursor;
    let kept = Kept {
        open: if params.confirm == DELETE_DIALOG {
            DELETE_DIALOG
        } else if params.confirm == MERGE_DIALOG {
            MERGE_DIALOG
        } else {
            ""
        },
        ..Kept::default()
    };
    render(
        &portal,
        session.as_deref(),
        &Shown {
            id: &id,
            mr: &mr,
            cursor: &cursor,
        },
        kept,
        merge_request_drafts::done(&params.done).map(Banner::info),
        StatusCode::OK,
    )
    .await
}

#[cfg(test)]
#[path = "merge_request_pages_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "source_branch_tests.rs"]
mod source_branch_tests;

#[cfg(test)]
#[path = "merge_locks_tests.rs"]
mod merge_locks_tests;

#[cfg(test)]
#[path = "merge_request_provenance_tests.rs"]
mod provenance_tests;

#[cfg(test)]
#[path = "merge_request_anonymous_tests.rs"]
mod anonymous_tests;
