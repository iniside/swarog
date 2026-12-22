//! The caller's draft comments on the merge request pages: the one read of them, the cards the pages draw them as,
//! the Review popover's model and their places on Files changed. A draft is read with the caller's own token only.

use std::collections::HashMap;
use std::time::Duration;

use serde::Serialize;

use crate::gateway::review::{DraftComment, MergeRequest, ReviewComment};
use crate::gateway::OpError;
use crate::merge_request_pages::{when, Thread};
use crate::pages_diff::{row_of, FileDiff};
use crate::source_branch::rev;
use crate::views::{initials, User};
use crate::{markdown, read_budget, Portal};

/// How long the read of the drafts may take: a limit of its own, so it never holds back the rest of the page.
pub(crate) const DRAFTS_BUDGET: Duration = Duration::from_secs(2);
/// The most drafts one review takes (`reviewapi::MAX_DRAFT_COMMENTS`).
const MOST_DRAFTS: usize = 50;

/// What the page knows of the caller's drafts.
pub(crate) enum Drafts {
    /// Nobody who may write, or a gateway without the ops: the page shows nothing of drafts.
    Absent,
    /// The read failed or ran late: the page says so and sends none.
    Unreadable,
    Held(Vec<DraftComment>),
}

impl Drafts {
    pub(crate) fn held(&self) -> &[DraftComment] {
        match self {
            Drafts::Held(drafts) => drafts,
            _ => &[],
        }
    }

    pub(crate) fn unreadable(&self) -> bool {
        matches!(self, Drafts::Unreadable)
    }
}

/// The caller's drafts on merge request `mr`, read with `bearer`, their own token; none without one.
pub(crate) async fn read(portal: &Portal, bearer: Option<&str>, mr: &str) -> Drafts {
    let Some(bearer) = bearer else { return Drafts::Absent };
    let what = format!("the pending comments of merge request {mr}");
    match tokio::time::timeout(DRAFTS_BUDGET, portal.gateway.review(bearer).drafts(mr)).await {
        Ok(Ok(drafts)) => Drafts::Held(drafts),
        // The merge request was just read, so a missing route is what answers 404.
        Ok(Err(OpError::NotFound)) => Drafts::Absent,
        Ok(Err(error)) => {
            read_budget::failed(&what, &error);
            Drafts::Unreadable
        }
        Err(_) => {
            read_budget::late(&what, DRAFTS_BUDGET);
            Drafts::Unreadable
        }
    }
}

/// What the caller typed into forms that hold drafts, shown again when the page is drawn over a form's answer.
#[derive(Default)]
pub(crate) struct Typed {
    pub(crate) body: String,
    pub(crate) verdict: String,
    /// The source head the popover was drawn on; empty takes the one read now.
    pub(crate) head: String,
    /// The popover to draw open: `review` (Conversation), `head` or `bar` (Files changed); else empty.
    pub(crate) open: &'static str,
    /// The text typed into a draft's edit box, by draft id.
    pub(crate) edits: HashMap<String, String>,
    /// Text whose form the page no longer draws.
    pub(crate) lost: Option<String>,
}

/// One draft as the pages draw it.
#[derive(Clone, Serialize)]
pub(crate) struct Card {
    pub(crate) id: String,
    author: String,
    initials: String,
    when: String,
    /// The draft answers a thread, so it names no place.
    reply: bool,
    file: String,
    line: i64,
    /// The short revision it was written on, when that is not the source head.
    rev: String,
    /// The popover list's line: "DefaultEngine.ini line 213".
    label: String,
    /// The body as typed, for the popover list.
    excerpt: String,
    /// The body rendered, for a card in place.
    html: String,
    /// What the edit box holds.
    text: String,
    /// The edit box holds text the server did not take, so it is drawn open.
    edited: bool,
}

/// Who and where the cards are drawn for.
pub(crate) struct Drawn<'a> {
    pub(crate) mr: &'a MergeRequest,
    pub(crate) comments: &'a [ReviewComment],
    pub(crate) user: Option<&'a User>,
    pub(crate) repo_href: &'a str,
    pub(crate) now: u64,
    pub(crate) typed: &'a Typed,
}

impl Drawn<'_> {
    pub(crate) fn cards(&self, drafts: &[DraftComment]) -> Vec<Card> {
        drafts.iter().map(|draft| self.card(draft)).collect()
    }

    fn card(&self, draft: &DraftComment) -> Card {
        let handle = self.user.map_or("", |user| user.handle.as_str());
        let older = !draft.revision.is_empty() && !draft.revision.eq_ignore_ascii_case(&self.mr.source_head);
        // A form sends every edit box, changed or not, with CRLF line ends.
        let lines = |text: &str| text.replace("\r\n", "\n");
        let typed = self
            .typed
            .edits
            .get(&draft.id)
            .filter(|typed| lines(typed) != lines(&draft.body));
        Card {
            id: draft.id.clone(),
            author: handle.to_string(),
            initials: initials(handle),
            when: when(&draft.created_at, self.now),
            reply: !draft.thread_root.is_empty(),
            file: draft.file.clone(),
            line: draft.line,
            rev: if older { rev(&draft.revision) } else { String::new() },
            label: self.label(draft, older),
            excerpt: draft.body.clone(),
            html: markdown::render(&draft.body, self.repo_href, "", ""),
            text: typed.unwrap_or(&draft.body).clone(),
            edited: typed.is_some(),
        }
    }

    fn label(&self, draft: &DraftComment, older: bool) -> String {
        let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
        let mut label = if !draft.thread_root.is_empty() {
            let root = self
                .comments
                .iter()
                .find(|c| c.id.eq_ignore_ascii_case(&draft.thread_root));
            match root {
                Some(root) if !root.file.is_empty() && root.line > 0 => {
                    format!("Reply on {} line {}", name(&root.file), root.line)
                }
                Some(root) if !root.file.is_empty() => format!("Reply on {}", name(&root.file)),
                Some(root) if !root.author_handle.is_empty() => format!("Reply to {}", root.author_handle),
                _ => "Reply in a thread".to_string(),
            }
        } else if draft.file.is_empty() {
            "On the merge request".to_string()
        } else if draft.line > 0 {
            format!("{} line {}", name(&draft.file), draft.line)
        } else {
            format!("{}, whole file", name(&draft.file))
        };
        if older {
            label.push_str(", older revision");
        }
        label
    }
}

/// The "Finish your review" popover.
#[derive(Serialize)]
pub(crate) struct Pop {
    /// Approve and Request changes are offered: the caller is not the author.
    verdicts: bool,
    /// The third choice, Comment, is offered: the gateway takes it.
    comment: bool,
    /// The radio drawn checked. A value no radio has checks none, so a refused choice never comes back as another.
    choice: String,
    /// The drafts sent with the review, exactly the ones listed.
    rows: Vec<Card>,
    /// "4 comments go out with this review"; empty when none is listed.
    heading: String,
    /// The list is read and empty.
    none: bool,
    full: bool,
    unreadable: bool,
    /// The source head the review is of: the one the reviewer was shown, until a review is refused for it.
    head: String,
    /// The source branch is no longer at `head`.
    moved: bool,
}

/// The popover of merge request `mr`, `author` being the caller's; none for a request that is not open, and for the
/// author on a gateway without drafts.
pub(crate) fn pop(mr: &MergeRequest, author: bool, drafts: &Drafts, rows: Vec<Card>, typed: &Typed) -> Option<Pop> {
    let comment = !matches!(drafts, Drafts::Absent);
    if mr.state != "open" || (author && !comment) {
        return None;
    }
    let choice = match typed.verdict.as_str() {
        _ if author => "comment",
        "" => "approve",
        other => other,
    };
    let heading = match rows.len() {
        0 => String::new(),
        1 => "1 comment goes out with this review".to_string(),
        n => format!("{n} comments go out with this review"),
    };
    let head = if typed.head.is_empty() {
        &mr.source_head
    } else {
        &typed.head
    };
    Some(Pop {
        head: head.clone(),
        moved: !head.eq_ignore_ascii_case(&mr.source_head),
        verdicts: !author,
        comment,
        choice: choice.to_string(),
        heading,
        none: matches!(drafts, Drafts::Held(_)) && rows.is_empty(),
        full: rows.len() >= MOST_DRAFTS,
        unreadable: drafts.unreadable(),
        rows,
    })
}

/// A thread holding the draft `card` alone.
fn alone(card: Card) -> Thread {
    Thread {
        root: None,
        root_id: String::new(),
        replies: Vec::new(),
        resolved: false,
        resolved_by_handle: String::new(),
        answerable: false,
        reply: String::new(),
        drafts: vec![card],
    }
}

/// Puts each reply draft among `cards` (those of `drafts`, in their order) into its thread of `threads`; answers
/// the others, and the replies whose thread is not there.
pub(crate) fn replies(drafts: &[DraftComment], cards: Vec<Card>, threads: &mut [Thread]) -> Vec<(DraftComment, Card)> {
    let mut rest = Vec::new();
    for (draft, card) in drafts.iter().zip(cards) {
        let thread = threads
            .iter_mut()
            .find(|t| !draft.thread_root.is_empty() && t.root_id.eq_ignore_ascii_case(&draft.thread_root));
        match thread {
            Some(thread) => thread.drafts.push(card),
            None => rest.push((draft.clone(), card)),
        }
    }
    rest
}

/// The places of one diffed file that hold threads.
pub(crate) struct Places<'a> {
    pub(crate) diff: &'a mut FileDiff,
    pub(crate) outdated: &'a mut Vec<Thread>,
}

/// Puts a draft of `file` where a comment of that place goes: among the outdated ones, on the whole file, under its
/// row or among the lines the diff does not show of `places`, or in `elsewhere` when the page shows no diff of
/// `file`. A draft without a file has no place here.
pub(crate) fn place(
    draft: &DraftComment,
    card: Card,
    places: Option<Places<'_>>,
    source_head: &str,
    elsewhere: &mut Vec<Thread>,
) {
    if draft.file.is_empty() {
        return;
    }
    let thread = alone(card);
    let Some(Places { diff, outdated }) = places else {
        elsewhere.push(thread);
        return;
    };
    if !draft.revision.eq_ignore_ascii_case(source_head) {
        outdated.push(thread);
    } else if draft.line == 0 {
        diff.file_level.push(thread);
    } else if let Some(row) = row_of(diff, &draft.side, draft.line) {
        row.threads.push(thread);
    } else {
        diff.unplaced.push(thread);
    }
}

/// The banner a form of the drafts left, named by `?done=`.
pub(crate) fn done(done: &str) -> Option<&'static str> {
    match done {
        "added" => Some("Added to your review. Only you see it until you send it."),
        "saved" => Some("Pending comment saved."),
        "deleted" => Some("Pending comment deleted."),
        _ => None,
    }
}

#[cfg(test)]
#[path = "merge_request_drafts_tests.rs"]
mod tests;
