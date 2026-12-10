//! A merge request's Files changed page, `GET /r/{id}/mr/{mr}/files`, read-only: the diff from where the source branch
//! forked from the target branch to the source head, a line diff of each of the first changed files, and the line
//! threads of the merge request's first comment page placed by (file, side, line). Without a fork point the diff starts
//! at the merge request's base head and the page says so; a diff that could not be read is a notice.
//!
//! A thread on the rendered source head sits under its row (side `new` by the new line number, `old` by the old). One
//! on another revision is listed above its file as outdated, one on line 0 above it as file-level, one whose line no
//! rendered row shows above it too, and one on a file this page shows no diff of above all files: never dropped.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::Serialize;
use tonic::codegen::Bytes;

use crate::browse_pages::{now_ms, page, user};
use crate::gateway::review::{MergeRequest, ReviewComment};
use crate::history_pages::{gather, read, READS_TIME};
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::history::{Diff, RevisionRef};
use crate::lore::RepositoryId;
use crate::merge_request_pages::{head, read_merge_request, read_only_threads, Head, Read, Thread};
use crate::merge_request_revisions::{fork_point, ForkPoint};
use crate::pages::encode_path;
use crate::pages_history::{self, DiffRow, Diffs, FileDiff, FileRow, DIFF_CAP_LABEL, DIFF_TIME, MAX_DIFFS};
use crate::session::Session;
use crate::views::User;
use crate::Portal;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/{mr}/files", get(view))
}

/// One diffed file with the threads listed above it.
#[derive(Serialize)]
struct Section {
    #[serde(flatten)]
    diff: FileDiff,
    /// Threads on this file at another revision than the rendered source head.
    outdated: Vec<Thread>,
    /// Threads on the whole file (line 0).
    file_level: Vec<Thread>,
    /// Threads on a line no rendered row shows: outside the hunks, or in a diff not shown line by line.
    unplaced: Vec<Thread>,
}

#[derive(Serialize)]
struct FilesPage {
    title: String,
    user: Option<User>,
    repo_name: String,
    repo_href: String,
    href: String,
    head: Head,
    tab: &'static str,
    /// The diff could not be read: the page says so in place of the files.
    failed: bool,
    /// There is no fork point from the target branch: the diff starts at the merge request's base head.
    fork_unknown: bool,
    count: usize,
    added: usize,
    removed: usize,
    files: Vec<FileRow>,
    sections: Vec<Section>,
    /// Threads on files this page shows no diff of.
    elsewhere: Vec<Thread>,
    /// Changed files listed without a diff.
    undiffed: usize,
    /// The content reads stopped at the page's deadline: the files past them are listed without a diff.
    late: bool,
    max_diffs: usize,
    cut: bool,
    cap: &'static str,
    /// The comments go on past the first page: the threads of the later pages are not placed here.
    more_comments: bool,
}

/// What was read for the page: the diff, both sides of its first files and whether it starts at a fork point.
struct Compared {
    diff: Diff,
    reads: Vec<(pages_history::Read, pages_history::Read)>,
    late: bool,
    forked: bool,
}

/// The diff from the fork point (else the base head) to the source head and the content of its first [`MAX_DIFFS`]
/// changed files, both sides each, under one deadline.
async fn compare(
    portal: &Portal,
    session: &Session,
    repository: RepositoryId,
    mr: &MergeRequest,
) -> Result<Compared, BrowseError> {
    let deadline = tokio::time::Instant::now() + READS_TIME;
    let source = unhex(&mr.source_head, "source head")?;
    let repo = Repo::open(portal, Some(session), repository, Instant::now()).await?;
    let ForkPoint { fork, .. } = fork_point(&repo, mr).await;
    let forked = fork.is_some();
    let base = match fork {
        Some(fork) => fork,
        None => unhex(&mr.base_head, "base head")?,
    };
    let diff = repo.diff(RevisionRef::Signature(base), RevisionRef::Signature(source)).await?;
    // Collected first: a lazy iterator held across the awaits would make the handler not Send.
    let pairs: Vec<_> = pages_history::file_changes(&diff)
        .into_iter()
        .take(MAX_DIFFS)
        .map(|change| async {
            tokio::join!(read(&repo, change.content_from.as_ref()), read(&repo, change.content_to.as_ref()))
        })
        .collect();
    let (reads, late) = gather(pairs, deadline).await;
    Ok(Compared { diff, reads, late, forked })
}

fn unhex(text: &str, what: &str) -> Result<Bytes, BrowseError> {
    pages_history::unhex(text).map(Bytes::from).ok_or_else(|| not_found(format_args!("the {what} {text:?} is not hex")))
}

/// The diffed files: each with its new and its old path (empty when it did not move), the line diffs and the counts.
struct Built {
    diffs: Diffs,
    paths: Vec<(String, String)>,
    count: usize,
}

/// The rendered row of `diff` that shows `line` of `side` ("old" or "new").
fn row_of<'a>(diff: &'a mut FileDiff, side: &str, line: i64) -> Option<&'a mut DiffRow> {
    let line = usize::try_from(line).ok().filter(|line| *line > 0)?;
    diff.hunks.iter_mut().flat_map(|hunk| hunk.rows.iter_mut()).find(|row| match side {
        "old" => row.old == Some(line),
        "new" => row.new == Some(line),
        _ => false,
    })
}

/// Places each thread with a file in `comments` on `sections` (whose new and old paths are `paths`), on the rendered
/// `source_head`; answers the threads on files no section shows.
fn place(
    comments: &[ReviewComment],
    threads: Vec<Thread>,
    sections: &mut [Section],
    paths: &[(String, String)],
    source_head: &str,
) -> Vec<Thread> {
    let roots: HashMap<String, &ReviewComment> = comments
        .iter()
        .filter(|c| c.thread_root.is_empty() && !c.file.is_empty())
        .map(|c| (c.id.to_ascii_lowercase(), c))
        .collect();
    let mut elsewhere = Vec::new();
    for thread in threads {
        // A thread about the whole merge request is the Conversation page's; review.get's first page holds the root
        // of every reply on it, so a thread without its root is not on this page.
        let Some(root) = roots.get(&thread.root_id.to_ascii_lowercase()) else { continue };
        let at = paths.iter().position(|(path, from)| *path == root.file || (!from.is_empty() && *from == root.file));
        let Some(section) = at.and_then(|at| sections.get_mut(at)) else {
            elsewhere.push(thread);
            continue;
        };
        if !root.revision.eq_ignore_ascii_case(source_head) {
            section.outdated.push(thread);
        } else if root.line == 0 {
            section.file_level.push(thread);
        } else if let Some(row) = row_of(&mut section.diff, &root.side, root.line) {
            row.threads.push(thread);
        } else {
            section.unplaced.push(thread);
        }
    }
    elsewhere
}

async fn view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
) -> Response {
    let Read { repository, view, repo_name, .. } = match read_merge_request(&portal, &session, &id, &mr, "").await {
        Ok(read) => read,
        Err(response) => return *response,
    };
    let repo_href = format!("/r/{}", repository.hex());
    let mr = &view.merge_request;
    let now = now_ms();
    let compared = compare(&portal, &session, repository, mr).await;
    let built = match compared {
        Ok(Compared { diff, reads, late, forked }) => {
            let cut = diff.cut;
            // The line diffs are CPU work bounded by DIFF_TIME: off the runtime's worker threads.
            let built = tokio::task::spawn_blocking(move || {
                let changes = pages_history::file_changes(&diff);
                let diffs = pages_history::diffs(&changes, &reads, Instant::now() + DIFF_TIME);
                let paths = changes.iter().take(diffs.diffs.len()).map(|c| (c.path.clone(), c.path_from.clone())).collect();
                Built { diffs, paths, count: changes.len() }
            })
            .await;
            match built {
                Ok(built) => Ok((built, late, forked, cut)),
                Err(error) => Err(BrowseError::Failed(format!("the files page was not built: {error}"))),
            }
        }
        Err(error) => Err(error),
    };
    let threads = read_only_threads(&view.comments, &repo_href, now);
    let model = FilesPage {
        title: format!("Files changed · {}", mr.title),
        user: user(Some(&session)),
        repo_name,
        href: format!("{repo_href}/mr/{}", encode_path(&mr.id)),
        head: head(mr, &repo_href, now),
        repo_href,
        tab: "files",
        failed: false,
        fork_unknown: false,
        count: 0,
        added: 0,
        removed: 0,
        files: Vec::new(),
        sections: Vec::new(),
        elsewhere: Vec::new(),
        undiffed: 0,
        late: false,
        max_diffs: MAX_DIFFS,
        cut: false,
        cap: DIFF_CAP_LABEL,
        more_comments: !view.next_cursor.is_empty(),
    };
    let model = match built {
        Ok((Built { diffs: Diffs { diffs, files, added, removed }, paths, count }, late, forked, cut)) => {
            let mut sections: Vec<Section> = diffs
                .into_iter()
                .map(|diff| Section { diff, outdated: Vec::new(), file_level: Vec::new(), unplaced: Vec::new() })
                .collect();
            let elsewhere = place(&view.comments, threads, &mut sections, &paths, &mr.source_head);
            let undiffed = count.saturating_sub(sections.len());
            FilesPage { fork_unknown: !forked, count, added, removed, files, sections, elsewhere, undiffed, late, cut, ..model }
        }
        Err(error) => {
            tracing::warn!("the diff of merge request {} could not be read: {error}", mr.id);
            FilesPage { failed: true, ..model }
        }
    };
    page(&portal, "merge-request-files.html", &model)
}

#[cfg(test)]
#[path = "merge_request_files_tests.rs"]
mod tests;
