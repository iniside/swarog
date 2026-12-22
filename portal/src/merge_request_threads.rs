//! A merge request's comments grouped into the threads its pages draw.

use std::collections::HashMap;

use serde::Serialize;

use crate::gateway::review::ReviewComment;
use crate::markdown;
use crate::merge_request_drafts::Card;
use crate::merge_request_forms::Kept;
use crate::merge_request_pages::{by, named, when};
use crate::views::initials;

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
    /// The caller's unsent replies and line comments, drawn on Files changed.
    pub(crate) drafts: Vec<Card>,
}

pub(crate) fn shown_comment(comment: &ReviewComment, repo_href: &str, now: u64) -> Comment {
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
pub(crate) fn threads(
    comments: &[ReviewComment],
    answers: bool,
    kept: &Kept,
    repo_href: &str,
    now: u64,
) -> Vec<Thread> {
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
