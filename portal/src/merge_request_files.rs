//! A merge request's Files changed page, `GET /r/{id}/mr/{mr}/files`, read-only: the diff from where the source branch
//! forked from the target branch to the source head, a line diff of each of the first changed files, and the line
//! threads of the merge request's first comment page placed by (file, side, line). Without a fork point the diff starts
//! at the merge request's base head and the page says so; a diff that could not be read is a notice.
//!
//! A thread on the rendered source head sits under its row (side `new` by the new line number, `old` by the old). One
//! on another revision is listed above its file as outdated, one on line 0 above it as file-level, one whose line no
//! rendered row shows above it too, and one on a file this page shows no diff of above all files: never dropped.
//!
//! Its forms, each checking the session's CSRF token before any call and sending its op once: a row's "comment" link
//! (`?file=F&line=N&side=old|new#c`) renders a comment form under that row, `line=0` one above the file, posting to
//! `POST /r/{id}/mr/{mr}/files/comment` with the rendered source head as the revision; and per file a viewed toggle,
//! `POST /r/{id}/mr/{mr}/files/viewed`, marking it viewed at that head or removing the mark. The caller's draft comments
//! sit among the threads ([`crate::merge_request_drafts`]); their forms are [`crate::merge_request_review`]'s. One `review.viewedFiles`
//! read per page shows each file viewed, changed since viewed (marked at another revision) or not. An op that took a
//! form answers 303 to the page, so a reload never sends it again; a refusal is the page with its banner and the text.

use std::collections::HashMap;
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
use crate::browse_pages::{now_ms, page, signed_in, COUNT_BUDGET};
use crate::diff_images::{read_files, Files};
use crate::gateway::review::{DraftComment, MergeRequest, NewComment, ReviewComment};
use crate::gateway::{OpError, LOCK_PAGE};
use crate::history_pages::READS_TIME;
use crate::lock_rows::{held, Held, HeldRow};
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::history::{Diff, RevisionRef};
use crate::lore::RepositoryId;
use crate::manage_pages::Banner;
use crate::merge_request_drafts::{self, Card, Drafts, Drawn, Places, Pop, Typed};
use crate::merge_request_pages::{
    checked, files_label, head, may, query_value, read_merge_request, read_only_threads, refusal, revision_count,
    revisions_text, token, when, Head, May, Read, Thread,
};
use crate::merge_request_revisions::fork_point;
use crate::pages::encode_path;
use crate::pages_diff::{
    self, binary_view, position, row_of, Binary, BinaryView, Diffs, FileDiff, FileRow, LineForm, DIFF_TIME, MAX_DIFFS,
};
use crate::pages_history::{self, DIFF_CAP_LABEL};
use crate::read_budget;
use crate::session::Session;
use crate::views::User;
use crate::Portal;

/// `GET /r/{id}/mr/{mr}/files`, which a visitor without a session may read.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/{mr}/files", get(view))
}

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/mr/{mr}/files/comment", post(comment))
        .route("/r/{id}/mr/{mr}/files/viewed", post(viewed))
}

/// The viewed marks one `review.viewedFiles` page answers at most (`reviewapi::MAX_PAGE_LIMIT`).
const VIEWED_PAGE: u32 = 100;

/// The comment form a link asks for: the file by its path, the line (0: the whole file) and its side.
#[derive(Default, Deserialize)]
#[serde(default)]
struct FilesParams {
    /// The draft form that redirected here ([`merge_request_drafts::done`]).
    done: String,
    file: String,
    line: String,
    side: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CommentForm {
    csrf: Option<String>,
    file: String,
    line: i64,
    side: String,
    revision: String,
    body: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ViewedForm {
    csrf: Option<String>,
    file: String,
    revision: String,
    /// None: the form sent no flag; refused with no call.
    viewed: Option<bool>,
}

/// Where the page shows its comment form, with the text it holds.
pub(crate) struct Target {
    pub(crate) file: String,
    pub(crate) line: i64,
    pub(crate) side: String,
    pub(crate) body: String,
}

/// One diffed file with the threads listed above it.
#[derive(Serialize)]
struct Section {
    #[serde(flatten)]
    diff: FileDiff,
    /// Threads on this file at another revision than the rendered source head.
    outdated: Vec<Thread>,
    /// The lock on the file on the source branch, another user's before the viewer's; none for no lock read.
    lock: Option<HeldRow>,
    /// `lock` is the viewer's own.
    lock_mine: bool,
}

/// The changed files under one folder, in the order the diff lists them.
#[derive(Serialize)]
struct Folder {
    /// The folder's path with its trailing slash ("Config/"); empty for the files at the repository's root.
    dir: String,
    rows: Vec<TreeRow>,
}

/// A changed file in its folder: its row with its file name and its 1-based place in the diff (its link target).
#[derive(Serialize)]
struct TreeRow {
    index: usize,
    name: String,
    #[serde(flatten)]
    file: FileRow,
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
    /// The tab counts and the head's "18 revisions", each none when it was not counted.
    files_count: Option<String>,
    revisions_count: Option<String>,
    revisions_text: Option<String>,
    /// The asset files' binary totals; none with no asset file, or when a changed file was not read.
    binary: Option<BinaryView>,
    /// "3 of 9 viewed"; none when the marks were not all read, the diff was cut or no file changed.
    viewed_count: Option<String>,
    /// The Edit and Review popovers, as the Conversation page draws them; their forms post to its routes.
    may: May,
    cursor: &'static str,
    open: &'static str,
    edit_title: String,
    edit_description: String,
    review_body: String,
    /// The Review popover, drawn twice; none where the caller has none.
    pop: Option<Pop>,
    /// The caller may add drafts here: a line form has both buttons and a draft can be edited.
    drafting: bool,
    /// The drafts could not be read.
    drafts_unreadable: bool,
    /// Text whose form the page no longer draws.
    lost: Option<String>,
    cancel: String,
    /// The source head the diff shows: the revision a comment or a viewed mark from this page names.
    revision: String,
    banner: Option<Banner>,
    /// The viewed marks could not be read: the page shows no viewed state.
    viewed_failed: bool,
    /// The viewed marks go on past one page: the files past it show as not viewed.
    viewed_more: bool,
    /// The diff could not be read: the page says so in place of the files.
    failed: bool,
    /// There is no fork point from the target branch: the diff starts at the merge request's base head.
    fork_unknown: bool,
    count: usize,
    added: usize,
    removed: usize,
    /// The changed files grouped by folder.
    tree: Vec<Folder>,
    sections: Vec<Section>,
    /// The image files past the diffed ones, each a row that links the file.
    linked: Vec<FileDiff>,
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
    /// The source branch was read but its locks could not be: the files show no lock.
    locks_failed: bool,
    /// The source branch holds more locks than the one page read: the files past them show no lock.
    locks_more: bool,
    lock_page: u32,
}

/// What was read for the page: the diff, both sides of its first files and whether it starts at a fork point.
pub(crate) struct Compared {
    diff: Diff,
    reads: Vec<(pages_diff::Read, pages_diff::Read)>,
    late: bool,
    linked: Vec<FileDiff>,
    pub(crate) forked: bool,
}

/// The pair of revisions a merge request's files are diffed between: from the fork point (`forked`), else the base
/// head, to the source head. The Files changed page and the Conversation page's counts diff this one pair.
pub(crate) struct Pair {
    pub(crate) base: Bytes,
    pub(crate) source: Bytes,
    pub(crate) forked: bool,
}

/// The [`Pair`] of `mr` with its branches `ends`.
pub(crate) fn diff_pair(mr: &MergeRequest, ends: &Ends) -> Result<Pair, BrowseError> {
    let source = unhex(&mr.source_head, "source head")?;
    let fork = fork_point(ends);
    let forked = fork.is_some();
    let base = match fork {
        Some(fork) => fork,
        None => unhex(&mr.base_head, "base head")?,
    };
    Ok(Pair { base, source, forked })
}

/// The changed files of `pair`: how many, and whether the diff was cut at its cap; one diff read, no content.
pub(crate) async fn changed(repo: &Repo<'_>, pair: Pair) -> Result<(usize, bool), BrowseError> {
    let diff = repo
        .diff(RevisionRef::Signature(pair.base), RevisionRef::Signature(pair.source))
        .await?;
    Ok((pages_diff::file_changes(&diff).len(), diff.cut))
}

/// The diff of `pair` and the content of its first [`MAX_DIFFS`] changed files, both sides each, read until `deadline`;
/// `sized` as in [`read_files`].
pub(crate) async fn compare(
    repo: &Repo<'_>,
    pair: Pair,
    sized: usize,
    deadline: tokio::time::Instant,
) -> Result<Compared, BrowseError> {
    let Pair { base, source, forked } = pair;
    compare_from(repo, base, source, forked, sized, deadline).await
}

impl Compared {
    /// The changed files the Files changed tab lists, whether the diff was cut at its cap, and the binary totals of the
    /// asset files from the sizes read, with no line diff; none when a size is unknown (see [`pages_diff::binary`]).
    pub(crate) fn totals(&self) -> (usize, bool, Option<Binary>) {
        let changes = pages_diff::file_changes(&self.diff);
        let binary = pages_diff::binary(&changes, &self.reads);
        (changes.len(), self.diff.cut, binary)
    }
}

/// The diff from `base` (the fork point when `forked`) to `source` and the content of its first [`MAX_DIFFS`] changed
/// files, both sides each, read until `deadline`; `sized` as in [`read_files`].
pub(crate) async fn compare_from(
    repo: &Repo<'_>,
    base: Bytes,
    source: Bytes,
    forked: bool,
    sized: usize,
    deadline: tokio::time::Instant,
) -> Result<Compared, BrowseError> {
    let diff = repo
        .diff(
            RevisionRef::Signature(base.clone()),
            RevisionRef::Signature(source.clone()),
        )
        .await?;
    Ok(compare_contents(repo, diff, (base, source), forked, sized, deadline).await)
}

/// [`compare_from`] over a diff already read: the contents of its first [`MAX_DIFFS`] changes, read until
/// `deadline`.
pub(crate) async fn compare_contents(
    repo: &Repo<'_>,
    diff: Diff,
    (from, to): (Bytes, Bytes),
    forked: bool,
    sized: usize,
    deadline: tokio::time::Instant,
) -> Compared {
    let changes = pages_diff::file_changes(&diff);
    let Files { reads, late, linked } = read_files(repo, (&from, &to), &changes, sized, deadline).await;
    if late {
        read_budget::missed("the diffs of the files past the content reads' deadline");
    }
    Compared {
        diff,
        reads,
        late,
        linked,
        forked,
    }
}

fn unhex(text: &str, what: &str) -> Result<Bytes, BrowseError> {
    pages_history::unhex(text)
        .map(Bytes::from)
        .ok_or_else(|| not_found(format_args!("the {what} {text:?} is not hex")))
}

/// The diffed files: each with its new and its old path (empty when it did not move), the line diffs and the counts.
pub(crate) struct Built {
    pub(crate) diffs: Diffs,
    pub(crate) paths: Vec<(String, String)>,
    /// The rows of the image pairs past the diffed files.
    pub(crate) linked: Vec<FileDiff>,
    /// The new path of every changed file, diffed or not, in the order of `diffs.files`.
    pub(crate) changed: Vec<String>,
    pub(crate) count: usize,
}

/// What [`build`] makes of a [`Compared`]: the files, whether the content reads stopped at the deadline (`late`),
/// whether the diff starts at a fork point and whether it was cut.
pub(crate) struct Shown {
    pub(crate) built: Built,
    pub(crate) late: bool,
    pub(crate) forked: bool,
    pub(crate) cut: bool,
}

/// The line diffs of `compared`: CPU work bounded by [`DIFF_TIME`], off the runtime's worker threads.
pub(crate) async fn build(compared: Compared) -> Result<Shown, BrowseError> {
    build_by(compared, None).await
}

/// [`build`] with the line diffs given up at `by` when it comes before [`DIFF_TIME`] is over.
pub(crate) async fn build_by(compared: Compared, by: Option<tokio::time::Instant>) -> Result<Shown, BrowseError> {
    let Compared {
        diff,
        reads,
        late,
        linked,
        forked,
    } = compared;
    let cut = diff.cut;
    let built = tokio::task::spawn_blocking(move || {
        let changes = pages_diff::file_changes(&diff);
        let own = Instant::now() + DIFF_TIME;
        let diffs = pages_diff::diffs(&changes, &reads, by.map_or(own, |by| own.min(by.into_std())));
        let paths = changes
            .iter()
            .take(diffs.diffs.len())
            .map(|c| (c.path.clone(), c.path_from.clone()))
            .collect();
        let changed = changes.iter().map(|c| c.path.clone()).collect();
        Built {
            diffs,
            paths,
            linked,
            changed,
            count: changes.len(),
        }
    })
    .await;
    match built {
        Ok(built) => Ok(Shown {
            built,
            late,
            forked,
            cut,
        }),
        Err(error) => Err(BrowseError::Failed(format!("the files page was not built: {error}"))),
    }
}

/// Puts the comment form `target` on its file among `sections` (whose new paths `paths` hold): above it for line 0,
/// else under the row showing its line of its side; nowhere when no rendered row shows that line.
fn aim(sections: &mut [Section], paths: &[(String, String)], target: Target) {
    let at = paths.iter().position(|(path, _)| *path == target.file);
    let Some(section) = at.and_then(|at| sections.get_mut(at)) else {
        return;
    };
    let (hunk, row, side) = if target.line == 0 {
        (0, 0, String::new())
    } else {
        let Some((hunk, row)) = position(&section.diff, &target.side, target.line) else {
            return;
        };
        (hunk, row, target.side)
    };
    section.diff.form = Some(LineForm {
        line: target.line,
        side,
        hunk,
        row,
        body: target.body,
    });
}

/// The changed `files` (whose new paths `changed` holds) grouped by folder: the files at the repository's root first,
/// under no heading, then each folder once, in the order the diff first names it, with its files in the diff's order.
/// Each row keeps its place in the diff as its link target.
fn tree(files: Vec<FileRow>, changed: &[String]) -> Vec<Folder> {
    let mut folders: Vec<Folder> = vec![Folder {
        dir: String::new(),
        rows: Vec::new(),
    }];
    let mut at_dir: HashMap<String, usize> = HashMap::from([(String::new(), 0)]);
    for (at, (file, path)) in files.into_iter().zip(changed).enumerate() {
        let path = path.trim_start_matches('/');
        let (dir, name) = path
            .rfind('/')
            .map_or(("", path), |slash| (&path[..=slash], &path[slash + 1..]));
        let row = TreeRow {
            index: at + 1,
            name: name.to_string(),
            file,
        };
        let slot = *at_dir.entry(dir.to_string()).or_insert_with(|| {
            folders.push(Folder {
                dir: dir.to_string(),
                rows: Vec::new(),
            });
            folders.len() - 1
        });
        folders[slot].rows.push(row);
    }
    folders.retain(|folder| !folder.rows.is_empty());
    folders
}

/// What a section shows of the caller's viewed mark on `file` (see [`Section::viewed`]), the marks read `marks`.
fn viewed_state(marks: Option<&HashMap<String, String>>, file: &str, source_head: &str) -> &'static str {
    let Some(marks) = marks else { return "unknown" };
    match marks.get(file) {
        Some(revision) if revision.eq_ignore_ascii_case(source_head) => "viewed",
        Some(_) => "changed",
        None => "none",
    }
}

/// The lock `held` holds on the file at `path` (or `from`, the path it moved from), another user's before the
/// viewer's, and whether it is the viewer's; none for no lock or locks not read.
fn lock_on(held: Option<&Held>, path: &str, from: &str, now: u64) -> (Option<HeldRow>, bool) {
    let Some(held) = held else { return (None, false) };
    let path = path.trim_start_matches('/');
    let from = from.trim_start_matches('/');
    let on = |lock: &&crate::gateway::Lock| {
        let locked = lock.path.trim_start_matches('/');
        locked == path || (!from.is_empty() && locked == from)
    };
    let row = |lock: &crate::gateway::Lock| HeldRow::of(lock.clone(), |text| when(text, now));
    match (held.others.iter().find(on), held.mine.iter().find(on)) {
        (Some(lock), _) => (Some(row(lock)), false),
        (None, Some(lock)) => (Some(row(lock)), true),
        (None, None) => (None, false),
    }
}

/// Puts each draft of `standalone` where [`place`] puts a comment of its place, on the rendered `source_head`.
fn place_drafts(
    standalone: Vec<(DraftComment, Card)>,
    sections: &mut [Section],
    paths: &[(String, String)],
    source_head: &str,
    elsewhere: &mut Vec<Thread>,
) {
    for (draft, card) in standalone {
        let at = paths.iter().position(|(path, _)| *path == draft.file);
        let places = at.and_then(|at| sections.get_mut(at)).map(|section| Places {
            diff: &mut section.diff,
            outdated: &mut section.outdated,
        });
        merge_request_drafts::place(&draft, card, places, source_head, elsewhere);
    }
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
        let Some(root) = roots.get(&thread.root_id.to_ascii_lowercase()) else {
            continue;
        };
        let at = paths
            .iter()
            .position(|(path, from)| *path == root.file || (!from.is_empty() && *from == root.file));
        let Some(section) = at.and_then(|at| sections.get_mut(at)) else {
            elsewhere.push(thread);
            continue;
        };
        if !root.revision.eq_ignore_ascii_case(source_head) {
            section.outdated.push(thread);
        } else if root.line == 0 {
            section.diff.file_level.push(thread);
        } else if let Some(row) = row_of(&mut section.diff, &root.side, root.line) {
            row.threads.push(thread);
        } else {
            section.diff.unplaced.push(thread);
        }
    }
    elsewhere
}

async fn view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, mr)): Path<(String, String)>,
    params: Result<Query<FilesParams>, QueryRejection>,
) -> Response {
    let params = params.ok().map(|Query(params)| params);
    let done = params.as_ref().map(|params| params.done.clone());
    let target = params.and_then(|params| {
        let line = params.line.parse().ok()?;
        Some(Target {
            file: params.file,
            line,
            side: params.side,
            body: String::new(),
        })
    });
    let banner = done.and_then(|done| merge_request_drafts::done(&done).map(Banner::info));
    render(
        &portal,
        session.as_deref(),
        &id,
        &mr,
        target,
        Typed::default(),
        banner,
        StatusCode::OK,
    )
    .await
}

/// The page of merge request `mr` of repository `id` (as the URL wrote it) with the comment form `target`, what the
/// draft forms held (`typed`) and `banner`, answering `status`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn render(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    mr: &str,
    target: Option<Target>,
    typed: Typed,
    banner: Option<Banner>,
    status: StatusCode,
) -> Response {
    // Boxed: inlined into a refused form's handler, its reads overflow the stack.
    Box::pin(render_page(portal, session, id, mr, target, typed, banner, status)).await
}

#[allow(clippy::too_many_arguments)]
async fn render_page(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    mr: &str,
    target: Option<Target>,
    typed: Typed,
    banner: Option<Banner>,
    status: StatusCode,
) -> Response {
    let Read {
        repository,
        bearer,
        view,
        repo_name,
        ends,
    } = match read_merge_request(portal, session, id, mr, "").await {
        Ok(read) => read,
        Err(response) => return *response,
    };
    // Only a session whose repository opened with its own token writes: a visitor, or a user with no grant on a public
    // repository, gets the read-only page with no forms and no viewed marks.
    let writer = session.filter(|_| bearer.is_some());
    let target = target.filter(|_| writer.is_some());
    let repo_href = format!("/r/{}", repository.hex());
    let mr = &view.merge_request;
    let now = now_ms();
    let review = portal.gateway.review_as(bearer.as_deref());
    let source = ends.source.as_ref().map(|branch| branch.name.as_str());
    let deadline = tokio::time::Instant::now() + READS_TIME;
    let ((compared, revisions), marks, locks, drafts) = tokio::join!(
        async {
            let opened = async {
                let repo = Repo::open(portal, session, repository, Instant::now()).await?;
                Ok::<_, BrowseError>((repo, diff_pair(mr, &ends)?))
            };
            match opened.await {
                Ok((repo, pair)) => {
                    let fork = pair.forked.then(|| pair.base.clone());
                    let counting = tokio::time::Instant::now() + COUNT_BUDGET;
                    let revisions = revision_count(&repo, &ends, fork, pair.source.clone(), counting, &mr.id);
                    tokio::join!(compare(&repo, pair, usize::MAX, deadline), revisions)
                }
                Err(error) => (Err(error), None),
            }
        },
        async {
            match writer {
                Some(_) => Some(review.viewed_files(&mr.id, "", VIEWED_PAGE).await),
                None => None,
            }
        },
        held(
            portal,
            writer.map(|writer| writer.user_id.as_str()),
            bearer.as_deref(),
            &repository,
            source
        ),
        merge_request_drafts::read(portal, writer.and(bearer.as_deref()), &mr.id),
    );
    let locks_failed = source.is_some() && locks.is_none();
    let locks_more = locks.as_ref().is_some_and(|held| held.more);
    let (marks, viewed_more) = match marks {
        None => (None, false),
        Some(Ok(page)) => {
            let more = !page.next_cursor.is_empty();
            (
                Some(
                    page.items
                        .into_iter()
                        .map(|mark| (mark.file, mark.revision))
                        .collect::<HashMap<_, _>>(),
                ),
                more,
            )
        }
        Some(Err(error)) => {
            read_budget::failed(&format!("the viewed marks on merge request {}", mr.id), &error);
            (None, false)
        }
    };
    // The binary totals of the sizes read, by the rule the Conversation page's Details line uses.
    let binary = compared
        .as_ref()
        .ok()
        .and_then(|compared| binary_view(compared.totals().2));
    let built = match compared {
        Ok(compared) => build(compared).await,
        Err(error) => Err(error),
    };
    let mut threads = read_only_threads(&view.comments, &repo_href, now);
    let user = signed_in(portal, session).await;
    let drawn = Drawn {
        mr,
        comments: &view.comments,
        user: user.as_ref(),
        repo_href: &repo_href,
        now,
        typed: &typed,
    };
    let cards = drawn.cards(drafts.held());
    let pop = writer.and_then(|writer| {
        let author = mr.author_id.eq_ignore_ascii_case(&writer.user_id);
        merge_request_drafts::pop(mr, author, &drafts, cards.clone(), &typed)
    });
    let standalone = merge_request_drafts::replies(drafts.held(), cards, &mut threads);
    let model = FilesPage {
        title: format!("Files changed · {}", mr.title),
        user,
        repo_name,
        href: format!("{repo_href}/mr/{}", encode_path(&mr.id)),
        head: head(mr, &ends, &repo_href, now),
        tab: "files",
        files_count: None,
        revisions_text: revisions_text(revisions.as_deref()),
        revisions_count: revisions,
        binary,
        viewed_count: None,
        may: may(mr, writer),
        cursor: "",
        open: typed.open,
        edit_title: mr.title.clone(),
        edit_description: mr.description.clone(),
        review_body: typed.body,
        pop,
        drafting: writer.is_some() && mr.state == "open" && !matches!(drafts, Drafts::Absent),
        drafts_unreadable: drafts.unreadable(),
        lost: typed.lost,
        cancel: format!("{repo_href}/mr/{}/files", encode_path(&mr.id)),
        repo_href,
        revision: mr.source_head.clone(),
        banner,
        viewed_failed: writer.is_some() && marks.is_none(),
        viewed_more,
        failed: false,
        fork_unknown: false,
        count: 0,
        added: 0,
        removed: 0,
        tree: Vec::new(),
        sections: Vec::new(),
        linked: Vec::new(),
        elsewhere: Vec::new(),
        undiffed: 0,
        late: false,
        max_diffs: MAX_DIFFS,
        cut: false,
        cap: DIFF_CAP_LABEL,
        more_comments: !view.next_cursor.is_empty(),
        locks_failed,
        locks_more,
        lock_page: LOCK_PAGE,
    };
    let model = match built {
        Ok(Shown {
            built:
                Built {
                    diffs:
                        Diffs {
                            diffs,
                            files,
                            added,
                            removed,
                            ..
                        },
                    paths,
                    mut linked,
                    changed,
                    count,
                },
            late,
            forked,
            cut,
        }) => {
            let mut sections: Vec<Section> = diffs
                .into_iter()
                .zip(&paths)
                .map(|(mut diff, (path, from))| {
                    let (lock, lock_mine) = lock_on(locks.as_ref(), path, from, now);
                    diff.file = path.clone();
                    diff.line_href = if writer.is_some() {
                        format!("{}/files?file={}", model.href, query_value(path))
                    } else {
                        String::new()
                    };
                    diff.viewed = viewed_state(marks.as_ref(), path, &mr.source_head);
                    diff.size_pair = true;
                    Section {
                        diff,
                        outdated: Vec::new(),
                        lock,
                        lock_mine,
                    }
                })
                .collect();
            linked.iter_mut().for_each(|row| row.size_pair = true);
            let mut elsewhere = place(&view.comments, threads, &mut sections, &paths, &mr.source_head);
            place_drafts(standalone, &mut sections, &paths, &mr.source_head, &mut elsewhere);
            if let Some(target) = target {
                aim(&mut sections, &paths, target);
            }
            let undiffed = count.saturating_sub(sections.len());
            // Counted only over marks all read and a diff not cut, so never a wrong number.
            let viewed_count = marks
                .as_ref()
                .filter(|_| !viewed_more && !cut && count > 0)
                .map(|marks| {
                    let viewed = changed
                        .iter()
                        .filter(|path| viewed_state(Some(marks), path, &mr.source_head) == "viewed")
                        .count();
                    format!("{viewed} of {count} viewed")
                });
            let tree = tree(files, &changed);
            let files_count = Some(files_label(count, cut));
            FilesPage {
                fork_unknown: !forked,
                files_count,
                viewed_count,
                count,
                added,
                removed,
                tree,
                sections,
                linked,
                elsewhere,
                undiffed,
                late,
                cut,
                ..model
            }
        }
        Err(error) => {
            read_budget::failed(&format!("the diff of merge request {}", mr.id), &error);
            FilesPage { failed: true, ..model }
        }
    };
    let mut response = page(portal, "merge-request-files.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

/// The answer to a form of the page that answered `sent`: 303 to the page (at its comment form when the form was the
/// comment `target`) when the op took it, since review.comment and review.viewed are not safe to send twice; else the
/// page with the refusal's banner and the comment form `target` with its text.
async fn answered(
    portal: &Portal,
    session: &Session,
    id: &str,
    mr: &str,
    sent: Result<(), OpError>,
    doing: &str,
    target: Option<Target>,
) -> Response {
    let error = match sent {
        Ok(()) => {
            let repository = RepositoryId::parse(id).map_or_else(|| id.to_string(), |id| id.hex());
            let fragment = if target.is_some() { "#c" } else { "" };
            return Redirect::to(&format!("/r/{repository}/mr/{}/files{fragment}", encode_path(mr))).into_response();
        }
        Err(error) => error,
    };
    match refusal(portal, session, error, doing, mr).await {
        Ok((status, banner)) => {
            let typed = Typed::default();
            render(portal, Some(session), id, mr, target, typed, Some(banner), status).await
        }
        Err(page) => *page,
    }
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
        file: &form.file,
        line: form.line,
        side: &form.side,
        revision: &form.revision,
        ..NewComment::default()
    };
    let sent = portal.gateway.review(&token).comment(&mr, &new).await.map(drop);
    let target = Target {
        file: form.file,
        line: form.line,
        side: form.side,
        body: form.body,
    };
    answered(&portal, &session, &id, &mr, sent, "Commenting", Some(target)).await
}

async fn viewed(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<ViewedForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "viewed").await {
        return refusal;
    }
    let sent = match form.viewed {
        Some(viewed) => {
            portal
                .gateway
                .review(&token(&session).await)
                .viewed(&mr, &form.file, &form.revision, viewed)
                .await
        }
        None => Err(OpError::Invalid("viewed must be true or false".to_string())),
    };
    answered(&portal, &session, &id, &mr, sent, "Marking files viewed", None).await
}

#[cfg(test)]
#[path = "merge_request_files_tests.rs"]
pub(crate) mod tests;
