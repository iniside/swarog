//! A merge request's Conversation page, `GET /r/{id}/mr/{mr}` (open to a visitor without a session on a public repository,
//! who sees no form), and its forms: `POST /r/{id}/mr/{mr}/comment` (a
//! comment or, with `thread_root`, a reply), `resolve`, `review`, `close`, `reopen`, `ready`, `reviewers`, `edit` and
//! `delete-source-branch`. A merged or closed request still takes a reply and a resolve. A form
//! checks the session's CSRF token before any call and sends its op once. An op that took it answers 303 to the page (its
//! cursor kept), so a reload reads the page and never sends the op again; a refusal is the page read again with the
//! op's refusal as a banner over the values sent.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};
use tonic::codegen::Bytes;

use crate::branch_names::Ends;
use crate::browse_pages::{failed, now_ms, open, page, signed_in, COUNT_BUDGET};
use crate::checks;
use crate::gateway::review::{
    MergeRequest, MergeRequestView, NewComment, ReviewComment, Reviewer, SourceBranchDeletion, TimelineEvent,
};
use crate::gateway::OpError;
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::history::Count;
use crate::lore::RepositoryId;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_box::{self, MergeBox, Reads};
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
use crate::{markdown, Portal};

/// Comments per page.
const PAGE: u32 = 50;
/// `GET /r/{id}/mr/{mr}`, which a visitor without a session may read.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/{mr}", get(view))
}

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/mr/{mr}/comment", post(comment))
        .route("/r/{id}/mr/{mr}/resolve", post(resolve))
        .route("/r/{id}/mr/{mr}/review", post(review))
        .route("/r/{id}/mr/{mr}/close", post(close))
        .route("/r/{id}/mr/{mr}/reopen", post(reopen))
        .route("/r/{id}/mr/{mr}/ready", post(ready))
        .route("/r/{id}/mr/{mr}/reviewers", post(reviewers))
        .route("/r/{id}/mr/{mr}/edit", post(edit))
        .route("/r/{id}/mr/{mr}/delete-source-branch", post(delete_source))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PageParams {
    cursor: String,
    /// The dialog to render open ([`crate::confirm_dialog`]).
    confirm: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CommentForm {
    csrf: Option<String>,
    cursor: String,
    body: String,
    thread_root: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ResolveForm {
    csrf: Option<String>,
    cursor: String,
    comment_id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ReviewForm {
    csrf: Option<String>,
    cursor: String,
    verdict: String,
    body: String,
    /// The source head the page showed; empty: unchecked.
    head: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PlainForm {
    csrf: Option<String>,
    cursor: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ReviewersForm {
    csrf: Option<String>,
    cursor: String,
    reviewers: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct EditForm {
    csrf: Option<String>,
    cursor: String,
    title: String,
    description: String,
}

/// What a refused form sent, shown again in its form; `open` names the `<details>` form that stays open.
#[derive(Default)]
struct Kept {
    comment: String,
    reply_root: String,
    reply: String,
    review_body: String,
    review_verdict: String,
    reviewers: Option<String>,
    edit: Option<(String, String)>,
    open: &'static str,
    /// Why the source branch was not deleted.
    refused_delete: Option<SourceBranchDeletion>,
    /// The reopen was refused because the source branch is gone.
    source_gone: bool,
}

/// The dialog that confirms the delete of the source branch, and `?confirm=` naming it.
const DELETE_DIALOG: &str = "delete-source";
/// `reviewapi`'s Conflict reason for a reopen whose source branch was deleted.
const REOPEN_SOURCE_DELETED: &str = "the source branch was deleted; bring it back before you reopen";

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
pub(crate) struct Comment {
    pub(crate) author: String,
    pub(crate) initials: String,
    pub(crate) when: String,
    pub(crate) file: String,
    pub(crate) line: i64,
    pub(crate) body: String,
    /// `<agent type> · <model>`; none without provenance.
    pub(crate) by: Option<String>,
}

/// A thread: its root comment and the replies on this page. A reply whose root is on an earlier page is a thread
/// without a root, never answerable from here.
#[derive(Serialize)]
pub(crate) struct Thread {
    pub(crate) root: Option<Comment>,
    pub(crate) root_id: String,
    pub(crate) replies: Vec<Comment>,
    pub(crate) resolved: bool,
    pub(crate) resolved_by_handle: String,
    pub(crate) answerable: bool,
    pub(crate) reply: String,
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
    review: bool,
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
    review_verdict: String,
    /// The source head the review form posts as `head`.
    source_head: String,
    reviewers_text: String,
    edit_title: String,
    edit_description: String,
    open: &'static str,
}

/// The page a form or a link names: repository `id` as the URL wrote it, merge request `mr` and the comment page.
struct Shown<'a> {
    id: &'a str,
    mr: &'a str,
    cursor: &'a str,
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
fn named(handle: &str) -> String {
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

fn shown_comment(comment: &ReviewComment, repo_href: &str, now: u64) -> Comment {
    Comment {
        author: named(&comment.author_handle),
        initials: initials(&comment.author_handle),
        when: when(&comment.created_at, now),
        file: comment.file.clone(),
        line: comment.line,
        body: markdown::render(&comment.body, repo_href, "", ""),
        by: by(&comment.agent_type, &comment.model),
    }
}

/// The threads of `comments` (oldest first) as a page that takes no reply or resolve shows them.
pub(crate) fn read_only_threads(comments: &[ReviewComment], repo_href: &str, now: u64) -> Vec<Thread> {
    threads(comments, false, &Kept::default(), repo_href, now)
}

/// `comments` (oldest first) grouped by their thread root; only an unresolved thread with its root on this page takes a
/// reply or a resolve, from a caller who may (`answers`).
fn threads(comments: &[ReviewComment], answers: bool, kept: &Kept, repo_href: &str, now: u64) -> Vec<Thread> {
    let mut threads: Vec<Thread> = Vec::new();
    let mut by_root: HashMap<String, usize> = HashMap::new();
    for comment in comments {
        let shown = shown_comment(comment, repo_href, now);
        if comment.thread_root.is_empty() {
            by_root.insert(comment.id.to_ascii_lowercase(), threads.len());
            let reply = if kept.reply_root.eq_ignore_ascii_case(&comment.id) {
                kept.reply.clone()
            } else {
                String::new()
            };
            threads.push(Thread {
                root: Some(shown),
                root_id: comment.id.clone(),
                replies: Vec::new(),
                resolved: comment.resolved,
                resolved_by_handle: if comment.resolved {
                    comment.resolved_by_handle.clone()
                } else {
                    String::new()
                },
                answerable: answers && !comment.resolved,
                reply,
            });
            continue;
        }
        let root = comment.thread_root.to_ascii_lowercase();
        match by_root.get(&root) {
            Some(&at) => threads[at].replies.push(shown),
            None => {
                by_root.insert(root, threads.len());
                threads.push(Thread {
                    root: None,
                    root_id: comment.thread_root.clone(),
                    replies: vec![shown],
                    resolved: false,
                    resolved_by_handle: String::new(),
                    answerable: false,
                    reply: String::new(),
                });
            }
        }
    }
    threads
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
        now,
    } = input;
    let mr = &view.merge_request;
    let href = format!("{repo_href}/mr/{}", encode_path(&mr.id));
    let may = may(mr, session);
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
        .or_else(|| kept.source_gone.then(|| reopen_refused(&source)));
    let cleanup = (mr.state == "merged").then(|| cleanup(mr, &ends, &source.name, deletable));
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
    let merge = merge_box::merge_box(
        mr,
        &ends,
        &view.reviewers,
        &gate,
        &approvals,
        reads,
        &repo_href,
        |text| when(text, now),
    );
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
        review_body: kept.review_body,
        review_verdict: kept.review_verdict,
        source_head: mr.source_head.clone(),
        reviewers_text: kept.reviewers.unwrap_or(current),
        edit_title,
        edit_description,
        open: kept.open,
        repo_href,
        href,
    }
}

/// The forms the caller of `session` may use on merge request `mr`: the author edits an open one and marks a draft
/// ready, anyone else reviews it; without a session that may write, none.
pub(crate) fn may(mr: &MergeRequest, session: Option<&Session>) -> May {
    let Some(session) = session else {
        return May {
            edit: false,
            ready: false,
            review: false,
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
        review: !author && open,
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
/// may ask for, or what was merged into.
fn cleanup(mr: &MergeRequest, ends: &Ends, name: &str, deletable: bool) -> Cleanup {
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
        vec![
            source_branch::plain("Merged into "),
            source_branch::branch(&ends.target_name()),
            source_branch::plain("."),
        ]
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
                Ok((by_id, more)) => {
                    let mut names = Names {
                        by_id,
                        more,
                        failed: false,
                    };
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
async fn render(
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
    let (reads, counts, timeline, implements, deletable) = tokio::join!(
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
        None,
        StatusCode::OK,
    )
    .await
}

/// `reason` as a sentence: its first letter upper case, a full stop at its end.
pub(crate) fn sentence(reason: &str) -> String {
    let mut chars = reason.chars();
    let mut text: String = chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    if !text.ends_with('.') {
        text.push('.');
    }
    text
}

/// The banner and status of a refused write (`doing` names it in the retry text); `None` for an error that is a
/// page of its own.
fn refused(error: &OpError, doing: &str) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Invalid(reason) => (StatusCode::BAD_REQUEST, Banner::err(sentence(reason))),
        OpError::Conflict(reason) => (StatusCode::CONFLICT, Banner::err(sentence(reason))),
        OpError::Forbidden(_) => (StatusCode::FORBIDDEN, Banner::err("Only the author may do that.")),
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err(format!("{doing} is unavailable right now. Try again later.")),
        ),
        OpError::Unauthorized | OpError::NotFound | OpError::Failed(_) => return None,
    })
}

/// A write's refusal before any call: a form without the session's CSRF token, or a URL naming no repository.
pub(crate) async fn checked(
    portal: &Portal,
    session: &Session,
    csrf: Option<&str>,
    id: &str,
    what: &str,
) -> Option<Response> {
    if !csrf_ok(session, csrf) {
        tracing::warn!("{what} refused: the form does not carry the session's CSRF token");
        return Some(StatusCode::FORBIDDEN.into_response());
    }
    if RepositoryId::parse(id).is_none() {
        tracing::warn!("the repository id {id:?} in the URL is not a repository id");
        return Some(failed(portal, Some(session), &BrowseError::NotFound).await);
    }
    None
}

/// The answer to a write that answered `sent`: 303 to the page `at` names when the op took it, since review.comment
/// and review.review are not safe to send twice; else the page with the refusal's banner.
async fn answered(
    portal: &Portal,
    session: &Session,
    at: Shown<'_>,
    sent: Result<(), OpError>,
    doing: &str,
    kept: Kept,
) -> Response {
    let error = match sent {
        Ok(()) => {
            let repository = RepositoryId::parse(at.id).map_or_else(|| at.id.to_string(), |id| id.hex());
            let mut href = format!("/r/{repository}/mr/{}", encode_path(at.mr));
            if !at.cursor.is_empty() {
                href = format!("{href}?cursor={}", query_value(at.cursor));
            }
            return Redirect::to(&href).into_response();
        }
        Err(error) => error,
    };
    match refusal(portal, session, error, doing, at.mr).await {
        Ok((status, banner)) => render(portal, Some(session), &at, kept, Some(banner), status).await,
        Err(page) => *page,
    }
}

/// The banner and status of `error`, a write `doing` on merge request `mr` refused; the page of its own an error that
/// is no refusal answers instead.
pub(crate) async fn refusal(
    portal: &Portal,
    session: &Session,
    error: OpError,
    doing: &str,
    mr: &str,
) -> Result<(StatusCode, Banner), Box<Response>> {
    let Some(refusal) = refused(&error, doing) else {
        return Err(Box::new(failed(portal, Some(session), &BrowseError::from(error)).await));
    };
    tracing::warn!("{doing} on merge request {mr} refused: {error}");
    Ok(refusal)
}

pub(crate) async fn token(session: &Session) -> String {
    session.login.lock().await.access_token.clone()
}

async fn comment(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<CommentForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "comment").await {
        return refusal;
    }
    let token = token(&session).await;
    let new = NewComment {
        body: &form.body,
        thread_root: &form.thread_root,
        ..NewComment::default()
    };
    let sent = portal.gateway.review(&token).comment(&mr, &new).await.map(drop);
    let kept = if form.thread_root.is_empty() {
        Kept {
            comment: form.body,
            ..Kept::default()
        }
    } else {
        Kept {
            reply_root: form.thread_root,
            reply: form.body,
            ..Kept::default()
        }
    };
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Commenting",
        kept,
    )
    .await
}

async fn resolve(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<ResolveForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "resolve").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).resolve(&mr, &form.comment_id).await;
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Resolving",
        Kept::default(),
    )
    .await
}

async fn review(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<ReviewForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "review").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal
        .gateway
        .review(&token)
        .review(&mr, &form.verdict, &form.body, &form.head)
        .await
        .map(drop);
    let kept = Kept {
        review_body: form.body,
        review_verdict: form.verdict,
        open: "review",
        ..Kept::default()
    };
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Reviewing",
        kept,
    )
    .await
}

async fn close(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "close").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).close(&mr).await.map(drop);
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Closing",
        Kept::default(),
    )
    .await
}

async fn reopen(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "reopen").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).reopen(&mr).await.map(drop);
    if matches!(&sent, Err(OpError::Conflict(reason)) if reason == REOPEN_SOURCE_DELETED) {
        tracing::warn!("Reopening merge request {mr} refused: its source branch is deleted");
        let kept = Kept {
            source_gone: true,
            ..Kept::default()
        };
        let at = Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        };
        return render(&portal, Some(&session), &at, kept, None, StatusCode::CONFLICT).await;
    }
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Reopening",
        Kept::default(),
    )
    .await
}

/// Asks review to delete the source branch of a merged request, once. 303 to the page when the branch is gone; else the
/// page with why it was not deleted, or that the portal cannot tell when the answer was lost.
async fn delete_source(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "delete source branch").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal
        .gateway
        .review(&token)
        .delete_source_branches(std::slice::from_ref(&mr))
        .await;
    let unanswered = |result: &str| SourceBranchDeletion {
        merge_request_id: mr.clone(),
        result: result.to_string(),
        ..SourceBranchDeletion::default()
    };
    let answer = match sent {
        Ok(answers) => answers
            .into_iter()
            .find(|a| a.merge_request_id.eq_ignore_ascii_case(&mr))
            .unwrap_or_else(|| unanswered("unknown")),
        // The request may have reached review: the branch may be deleted.
        Err(error @ (OpError::Unavailable(_) | OpError::Failed(_))) => {
            tracing::warn!("delete source branch of merge request {mr}: {error}");
            unanswered("unknown")
        }
        Err(error @ OpError::Forbidden(_)) => {
            tracing::warn!("delete source branch of merge request {mr} refused: {error}");
            unanswered("forbidden")
        }
        Err(error) => {
            let at = Shown {
                id: &id,
                mr: &mr,
                cursor: &form.cursor,
            };
            return answered(
                &portal,
                &session,
                at,
                Err(error),
                "Deleting the branch",
                Kept::default(),
            )
            .await;
        }
    };
    let at = Shown {
        id: &id,
        mr: &mr,
        cursor: &form.cursor,
    };
    if source_branch::deleted(&answer.result) {
        return answered(&portal, &session, at, Ok(()), "Deleting the branch", Kept::default()).await;
    }
    tracing::warn!("delete source branch of merge request {mr} refused: {}", answer.result);
    let status = source_branch::refused(&answer, "", "").0;
    let kept = Kept {
        refused_delete: Some(answer),
        ..Kept::default()
    };
    render(&portal, Some(&session), &at, kept, None, status).await
}

async fn ready(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "ready").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).ready(&mr).await.map(drop);
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Marking ready",
        Kept::default(),
    )
    .await
}

/// The entries of a comma-separated list (labels, reviewer handles), each trimmed, empty ones dropped.
pub(crate) fn comma_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(str::to_string)
        .collect()
}

async fn reviewers(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<ReviewersForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "set reviewers").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal
        .gateway
        .review(&token)
        .set_reviewers(&mr, &comma_list(&form.reviewers))
        .await
        .map(drop);
    let kept = Kept {
        reviewers: Some(form.reviewers),
        open: "reviewers",
        ..Kept::default()
    };
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Changing reviewers",
        kept,
    )
    .await
}

async fn edit(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<EditForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "edit").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal
        .gateway
        .review(&token)
        .edit(&mr, &form.title, &form.description)
        .await
        .map(drop);
    let kept = Kept {
        edit: Some((form.title, form.description)),
        open: "edit",
        ..Kept::default()
    };
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Editing",
        kept,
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
#[path = "merge_request_provenance_tests.rs"]
mod provenance_tests;

#[cfg(test)]
#[path = "merge_request_anonymous_tests.rs"]
mod anonymous_tests;
