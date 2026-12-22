use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};
use serde::Deserialize;

use crate::browse_pages::failed;
use crate::gateway::review::{NewRevisionComment, RevisionComment, MAX_REVISION_COMMENTS_LIMIT};
use crate::gateway::OpError;
use crate::history_pages::render_revision;
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::manage_pages::Banner;
use crate::merge_request_pages::{checked, query_value, sentence, token, when, Comment, Thread};
use crate::pages_diff::{position, row_of, LineForm};
use crate::pages_history::{self, RevisionPage};
use crate::read_budget;
use crate::session::Session;
use crate::views::initials;
use crate::{markdown, Portal};

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/rev/{signature}/comment", post(comment))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct RevisionParams {
    pub(crate) file: String,
    pub(crate) line: String,
    pub(crate) side: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CommentForm {
    csrf: Option<String>,
    file: String,
    line: i64,
    side: String,
    thread_root: String,
    body: String,
}

pub(crate) struct Target {
    pub(crate) file: String,
    pub(crate) line: i64,
    pub(crate) side: String,
    pub(crate) body: String,
}

#[derive(Default)]
pub(crate) enum Kept {
    #[default]
    None,
    General(String),
    Placed(Target),
    Reply {
        root: String,
        body: String,
    },
}

/// The comments of a revision and whether there are more; `None` when they were not read: signed out, or review did not
/// answer them.
pub(crate) async fn read(
    portal: &Portal,
    session: Option<&Session>,
    repo_hex: &str,
    revision_hex: &str,
    deadline: tokio::time::Instant,
) -> Option<(Vec<RevisionComment>, bool)> {
    let session = session?;
    if repo_hex.len() != 32 || revision_hex.len() != 64 {
        return None;
    }
    let token = token(session).await;
    let review = portal.gateway.review(&token);
    let page = read_budget::by(
        deadline,
        "the comments of this revision",
        review.revision_comments(repo_hex, revision_hex, "", MAX_REVISION_COMMENTS_LIMIT),
    )
    .await;
    page.map(|page| (page.items, !page.next_cursor.is_empty()))
}

fn shown_comment(comment: &RevisionComment, repo_href: &str, now: u64) -> Comment {
    Comment {
        author: comment.author_handle.clone(),
        initials: initials(&comment.author_handle),
        when: when(&comment.created_at, now),
        file: comment.file.clone(),
        line: comment.line,
        body: markdown::render(&comment.body, repo_href, "", ""),
        by: None,
    }
}

fn build_threads(
    comments: &[RevisionComment],
    signed_in: bool,
    reply_kept: Option<(&str, &str)>,
    repo_href: &str,
    now: u64,
) -> Vec<Thread> {
    let mut threads: Vec<Thread> = Vec::new();
    let mut by_root: HashMap<String, usize> = HashMap::new();
    for comment in comments {
        let shown = shown_comment(comment, repo_href, now);
        if comment.thread_root.is_empty() {
            by_root.insert(comment.id.to_ascii_lowercase(), threads.len());
            let reply = reply_kept
                .filter(|(root, _)| root.eq_ignore_ascii_case(&comment.id))
                .map_or_else(String::new, |(_, body)| body.to_string());
            threads.push(Thread {
                root: Some(shown),
                root_id: comment.id.clone(),
                replies: Vec::new(),
                resolved: false,
                resolved_by_handle: String::new(),
                answerable: signed_in,
                reply,
                drafts: Vec::new(),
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
                    drafts: Vec::new(),
                });
            }
        }
    }
    threads
}

fn aim(page: &mut RevisionPage, paths: &[(String, String)], target: Target) {
    let at = paths.iter().position(|(path, _)| *path == target.file);
    let Some(diff) = at.and_then(|at| page.diffs.get_mut(at)) else {
        return;
    };
    let (hunk, row, side) = if target.line == 0 {
        (0, 0, String::new())
    } else {
        let Some((hunk, row)) = position(diff, &target.side, target.line) else {
            return;
        };
        (hunk, row, target.side)
    };
    diff.form = Some(LineForm {
        line: target.line,
        side,
        hunk,
        row,
        body: target.body,
    });
}

#[allow(clippy::too_many_arguments)] // eight unrelated inputs from one caller; a params struct would only rename them
pub(crate) fn apply(
    page: &mut RevisionPage,
    paths: &[(String, String)],
    comments: &[RevisionComment],
    more_comments: bool,
    kept: Kept,
    banner: Option<Banner>,
    signed_in: bool,
    now: u64,
) {
    page.banner = banner;
    page.more_comments = more_comments;
    if signed_in {
        for diff in &mut page.diffs {
            diff.line_href = format!("{}?file={}", page.href, query_value(&diff.file));
        }
    }
    let (general, placed, reply_kept) = match kept {
        Kept::None => (String::new(), None, None),
        Kept::General(body) => (body, None, None),
        Kept::Placed(target) => (String::new(), Some(target), None),
        Kept::Reply { root, body } => (String::new(), None, Some((root, body))),
    };
    page.comment = general;
    let reply_ref = reply_kept.as_ref().map(|(r, b)| (r.as_str(), b.as_str()));
    let threads = build_threads(comments, signed_in, reply_ref, &page.repo.href, now);
    let roots: HashMap<String, &RevisionComment> = comments
        .iter()
        .filter(|c| c.thread_root.is_empty() && !c.file.is_empty())
        .map(|c| (c.id.to_ascii_lowercase(), c))
        .collect();
    for thread in threads {
        let Some(root) = roots.get(&thread.root_id.to_ascii_lowercase()) else {
            page.general_threads.push(thread);
            continue;
        };
        let at = paths
            .iter()
            .position(|(path, from)| *path == root.file || (!from.is_empty() && *from == root.file));
        let Some(diff) = at.and_then(|at| page.diffs.get_mut(at)) else {
            page.elsewhere.push(thread);
            continue;
        };
        if root.line == 0 {
            diff.file_level.push(thread);
        } else if let Some(row) = row_of(diff, &root.side, root.line) {
            row.threads.push(thread);
        } else {
            diff.unplaced.push(thread);
        }
    }
    if signed_in {
        if let Some(target) = placed {
            aim(page, paths, target);
        }
    }
}

fn refused(error: &OpError) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Invalid(reason) => (StatusCode::BAD_REQUEST, Banner::err(sentence(reason))),
        OpError::Conflict(reason) => (StatusCode::CONFLICT, Banner::err(sentence(reason))),
        OpError::Forbidden(_) => (
            StatusCode::FORBIDDEN,
            Banner::err("You are not allowed to comment on this revision."),
        ),
        OpError::NotFound => (
            StatusCode::NOT_FOUND,
            Banner::err("This repository or revision could not be found."),
        ),
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err("Commenting is unavailable right now. Try again later."),
        ),
        OpError::Unauthorized | OpError::Failed(_) => return None,
    })
}

async fn comment(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, signature)): Path<(String, String)>,
    Form(form): Form<CommentForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "revision comment").await {
        return refusal;
    }
    let Some(sig_bytes) = pages_history::unhex(&signature) else {
        return failed(&portal, Some(&session), &BrowseError::NotFound).await;
    };
    let sig_hex = pages_history::hex(&sig_bytes);
    let repo_hex = RepositoryId::parse(&id).map_or_else(|| id.clone(), |r| r.hex());
    let token = token(&session).await;
    let new = NewRevisionComment {
        body: &form.body,
        file: &form.file,
        line: form.line,
        side: &form.side,
        thread_root: &form.thread_root,
    };
    let sent = portal
        .gateway
        .review(&token)
        .comment_revision(&repo_hex, &sig_hex, &new)
        .await;
    let error = match sent {
        Ok(created) => {
            let anchor = if created.thread_root.is_empty() {
                &created.id
            } else {
                &created.thread_root
            };
            return Redirect::to(&format!("/r/{repo_hex}/rev/{sig_hex}#c-{anchor}")).into_response();
        }
        Err(error) => error,
    };
    let Some((status, banner)) = refused(&error) else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    tracing::warn!("commenting on revision {sig_hex} refused: {error}");
    let kept = if !form.thread_root.is_empty() {
        Kept::Reply {
            root: form.thread_root,
            body: form.body,
        }
    } else if !form.file.is_empty() {
        Kept::Placed(Target {
            file: form.file,
            line: form.line,
            side: form.side,
            body: form.body,
        })
    } else {
        Kept::General(form.body)
    };
    render_revision(&portal, Some(&session), &id, &sig_hex, kept, Some(banner), status).await
}
