//! The view models of the browse pages (repositories, folder, file) and how each is built from
//! what the Lore client answered. A model carries finished strings: the templates only lay them
//! out. Linked entries are never read (D11 Q16): a link mount is a row that links to the
//! repository it names, or says it is linked from another repository.

use std::borrow::Cow;
use std::collections::HashMap;

use lore_wire::lore::model::v1::Branch;
use lore_wire::lore::thin_client::v1::{NodeType, Revision, TreeNode};
use serde::Serialize;

use crate::about::About;
use crate::gateway::tracker_types::Project;
use crate::gateway::Marks;
use crate::lore::{ListedRepository, Listing, Tree, TreeEntry, LISTING_CAP};
use crate::pages_history::hex;
use crate::request_id::{retry_form, RequestTag, RetryForm};
use crate::transfers::RETRY_SECONDS;
use crate::views::{initials, Names, User};

/// The page templates, registered next to the shell and the sign-in page.
pub(crate) const TEMPLATES: [(&str, &str); 42] = [
    ("checks-panel.html", include_str!("templates/checks-panel.html")),
    ("repositories.html", include_str!("templates/repositories.html")),
    ("explore.html", include_str!("templates/explore.html")),
    ("repo.html", include_str!("templates/repo.html")),
    ("file-change.html", include_str!("templates/file-change.html")),
    ("repo-files.html", include_str!("templates/repo-files.html")),
    ("repo-empty.html", include_str!("templates/repo-empty.html")),
    ("repo-folder.html", include_str!("templates/repo-folder.html")),
    ("about-head.html", include_str!("templates/about-head.html")),
    ("branch-picker.html", include_str!("templates/branch-picker.html")),
    ("file-text.html", include_str!("templates/file-text.html")),
    ("file-asset.html", include_str!("templates/file-asset.html")),
    ("history.html", include_str!("templates/history.html")),
    ("revision.html", include_str!("templates/revision.html")),
    ("branches.html", include_str!("templates/branches.html")),
    ("state.html", include_str!("templates/state.html")),
    ("repo-new.html", include_str!("templates/repo-new.html")),
    ("repo-settings.html", include_str!("templates/repo-settings.html")),
    (
        "merge-request-lists.html",
        include_str!("templates/merge-request-lists.html"),
    ),
    ("merge-requests.html", include_str!("templates/merge-requests.html")),
    (
        "repo-merge-requests.html",
        include_str!("templates/repo-merge-requests.html"),
    ),
    ("merge-request.html", include_str!("templates/merge-request.html")),
    (
        "merge-request-tabs.html",
        include_str!("templates/merge-request-tabs.html"),
    ),
    (
        "merge-request-actions.html",
        include_str!("templates/merge-request-actions.html"),
    ),
    (
        "merge-request-drafts.html",
        include_str!("templates/merge-request-drafts.html"),
    ),
    (
        "merge-request-revisions.html",
        include_str!("templates/merge-request-revisions.html"),
    ),
    (
        "merge-request-files.html",
        include_str!("templates/merge-request-files.html"),
    ),
    ("mergeability.html", include_str!("templates/mergeability.html")),
    (
        "mergeability-text.html",
        include_str!("templates/mergeability-text.html"),
    ),
    ("branch-select.html", include_str!("templates/branch-select.html")),
    ("revision-row.html", include_str!("templates/revision-row.html")),
    ("file-diff.html", include_str!("templates/file-diff.html")),
    ("file-row.html", include_str!("templates/file-row.html")),
    ("compare.html", include_str!("templates/compare.html")),
    (
        "merge-request-new.html",
        include_str!("templates/merge-request-new.html"),
    ),
    (
        "merge-request-pick.html",
        include_str!("templates/merge-request-pick.html"),
    ),
    ("repo-locks.html", include_str!("templates/repo-locks.html")),
    ("my-locks.html", include_str!("templates/my-locks.html")),
    ("agents.html", include_str!("templates/agents.html")),
    ("notifications.html", include_str!("templates/notifications.html")),
    (
        "notification-icon.html",
        include_str!("templates/notification-icon.html"),
    ),
    ("home.html", include_str!("templates/home.html")),
];

/// `bytes` as "412 B", "0.4 KB", "96.4 MB", "412 MB".
pub(crate) fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// How long before `now_ms` `at_ms` was (both Unix milliseconds): "6 min ago", "3 d ago".
pub(crate) fn ago(at_ms: u64, now_ms: u64) -> String {
    let secs = now_ms.saturating_sub(at_ms) / 1000;
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        86_400..=2_591_999 => format!("{} d ago", secs / 86_400),
        2_592_000..=31_535_999 => format!("{} mo ago", secs / 2_592_000),
        _ => format!("{} y ago", secs / 31_536_000),
    }
}

/// `path` as URL path segments: every byte but an unreserved one is percent-encoded.
pub(crate) fn encode_path(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub(crate) fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The "cut at 1,000" note's number.
const CAP: &str = "1,000";
const _: () = assert!(LISTING_CAP == 1000, "the cut note names 1,000");

#[derive(Serialize)]
pub(crate) struct RepositoriesPage {
    title: &'static str,
    user: Option<User>,
    count: usize,
    cap: &'static str,
    cut: bool,
    /// Whether the Visibility column is drawn: only when the anonymous client is configured.
    visibility: bool,
    /// The toolbar's filter as typed; empty when none.
    filter: String,
    rows: Vec<RepositoryRow>,
}

#[derive(Serialize)]
struct RepositoryRow {
    name: String,
    href: String,
    description: String,
    default_branch: String,
    public: bool,
    /// "6 min ago"; none when lorehub heard no push there.
    pushed: Option<String>,
    pushed_by: Option<String>,
    locks: Option<u32>,
    /// The open merge requests; none when they could not be counted or the visitor has no session.
    open: Option<i64>,
}

/// The listed repositories whose name, description or a topic holds `filter` (ignoring case, surrounding blanks trimmed).
pub(crate) fn matching<'a>(listing: &'a Listing<ListedRepository>, filter: &str) -> Vec<&'a ListedRepository> {
    let needle = filter.trim().to_lowercase();
    listing
        .entries
        .iter()
        .filter(|r| {
            needle.is_empty()
                || r.name.to_lowercase().contains(&needle)
                || r.description
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&needle)
                || r.topics.iter().any(|topic| topic.to_lowercase().contains(&needle))
        })
        .collect()
}

/// The repositories page over `listing`; `visibility` draws the Public/Private column. Only the
/// rows whose name, description or a topic holds `filter` (ignoring case) are drawn, the latest push first,
/// the rows with no push last, then by name; the head's count is the whole listing's. `open` holds the open merge
/// requests counted per repository id (hex); a row with no entry shows "—".
pub(crate) fn repositories(
    user: Option<User>,
    listing: &Listing<ListedRepository>,
    visibility: bool,
    filter: &str,
    open: &HashMap<String, i64>,
    now_ms: u64,
) -> RepositoriesPage {
    let filter = filter.trim();
    let mut kept = matching(listing, filter)
        .into_iter()
        .map(|r| (r.last_push_at.as_deref().and_then(rfc3339_ms), r))
        .collect::<Vec<_>>();
    kept.sort_by(|(a_at, a), (b_at, b)| b_at.cmp(a_at).then_with(|| a.name.cmp(&b.name)));
    let rows = kept
        .into_iter()
        .map(|(at, r)| RepositoryRow {
            name: r.name.clone(),
            href: format!("/r/{}", r.id.hex()),
            description: r.description.clone().unwrap_or_default(),
            default_branch: r.default_branch.clone(),
            public: r.public,
            pushed: at.map(|at| ago(at, now_ms)),
            pushed_by: at.and(r.last_push_handle.clone()),
            locks: r.locks,
            open: open.get(&r.id.hex()).copied(),
        })
        .collect::<Vec<_>>();
    RepositoriesPage {
        title: "Repositories",
        user,
        count: listing.entries.len(),
        cap: CAP,
        cut: listing.cut,
        visibility,
        filter: filter.to_string(),
        rows,
    }
}

/// Unix milliseconds of an RFC3339 UTC time as lorehub writes it (`2026-12-10T08:00:00.123456Z`);
/// none for any other shape.
pub(crate) fn rfc3339_ms(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    let shaped = b.len() >= 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[b.len() - 1] == b'Z';
    if !shaped {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<u64> {
        let part = text.get(range)?;
        part.bytes().all(|c| c.is_ascii_digit()).then(|| part.parse().ok())?
    };
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let millis = match &text[19..text.len() - 1] {
        "" => 0,
        frac if frac.len() > 1 && frac.starts_with('.') && frac[1..].bytes().all(|c| c.is_ascii_digit()) => {
            format!("{:0<3}", &frac[1..])[..3].parse().ok()?
        }
        _ => return None,
    };
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60
    {
        return None;
    }
    let days = u64::try_from(crate::pages_history::days_from_civil(
        year as i64,
        month as u32,
        day as u32,
    ))
    .ok()?;
    Some(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + millis)
}

/// What every repository page shows above its body.
#[derive(Serialize)]
pub(crate) struct RepoView {
    pub(crate) name: String,
    description: String,
    pub(crate) href: String,
    pub(crate) branch: String,
    /// The anonymous client may read the repository (its title says Public).
    public: bool,
    branches: String,
    clone: String,
    /// The issuer's device approval page (`<issuer>/device`, accounts' RFC 8628 page), where the Lore CLI's sign-in
    /// is approved: the Clone panel's "Connect a device" link. Empty when not known; the link is then not drawn.
    pub(crate) device: String,
    /// The caller holds `admin` or `owner` there: the Settings tab is drawn.
    settings: bool,
    /// The caller's access label ([`ListedRepository::access`]): the header badge and About's "Your access".
    pub(crate) access: &'static str,
    /// The badge tone of [`RepoView::access`].
    access_tone: &'static str,
    /// The caller lacks `write` there: the header draws the Read only chip.
    pub(crate) read_only: bool,
    /// The locks held there as lorehub last saw them, the Locks tab's count; none without the bridge.
    pub(crate) locks: Option<u32>,
    /// The open merge requests the Merge requests tab counts; none when unknown (no session, or the read failed).
    pub(crate) merge_requests: Option<i64>,
    default_branch: String,
    /// The query that keeps the page's branch on a link (`?branch=<name>`), empty on the default branch; on a page
    /// pinned to a revision it names that revision first ([`RepoView::pinned_query`]).
    pub(crate) on: String,
    /// The query of the page's branch alone, never a pinned revision: the links to History, which reads a branch.
    pub(crate) branch_on: String,
    /// The branch switcher's entries: the same page on each branch.
    pub(crate) switch: Vec<BranchLink>,
    /// The number of the revision a Files tab page is pinned to (`?rev=`): the picker names it in place of the branch.
    pub(crate) revision: Option<u64>,
    /// The repository's Issues page (`/r/<id>/issues`), when a readable project is linked.
    pub(crate) tracker_issues: Option<String>,
    /// The repository's Docs page (`/r/<id>/docs`), when a readable project is linked.
    pub(crate) tracker_docs: Option<String>,
    /// The repository's Roadmap page (`/r/<id>/roadmap`), when a readable project is linked.
    pub(crate) tracker_roadmap: Option<String>,
    /// The project's settings page (`/r/<id>/settings/tracker`), the Issues & Docs sub-tab, for a project admin.
    pub(crate) tracker_settings: Option<String>,
    /// The project's Duplicates settings page (`/r/<id>/settings/tracker/duplicates`), the Duplicates sub-tab, for a project admin.
    pub(crate) tracker_duplicates: Option<String>,
    /// The head's Pin or Unpin form: on the Files tab's root page of a signed-in user who reads the repository with
    /// their own token, when `lorehub.pinned` answered; none elsewhere.
    pub(crate) pin: Option<PinView>,
    /// Star and Watch: on the Files tab's root page only.
    pub(crate) marks: Option<MarksView>,
}

/// The head's Star and Watch: the counts, with the buttons for the caller's own state.
#[derive(Clone, Serialize)]
pub(crate) struct MarksView {
    pub(crate) stars: u32,
    pub(crate) watchers: u32,
    /// The sign-in link the buttons are for a visitor; none with a session.
    pub(crate) sign_in: Option<String>,
    /// The signed-in caller's own two states; none when they could not be read, which draws the counts alone.
    pub(crate) own: Option<Marks>,
    /// The page the forms go back to.
    pub(crate) back: String,
}

/// The head's Pin / Unpin form.
#[derive(Clone, Serialize)]
pub(crate) struct PinView {
    /// The caller pinned the repository: the form unpins it.
    pub(crate) pinned: bool,
    /// The page the form goes back to.
    pub(crate) back: String,
}

/// A link to a page on one branch.
#[derive(Clone, Serialize)]
pub(crate) struct BranchLink {
    pub(crate) name: String,
    pub(crate) href: String,
    /// The branch the page shows.
    pub(crate) current: bool,
    pub(crate) default: bool,
}

impl RepoView {
    pub(crate) fn new(repo: &ListedRepository, branches: &Listing<Branch>, clone_host: &str) -> Self {
        let count = branches.entries.len();
        RepoView {
            name: repo.name.clone(),
            description: repo.description.clone().unwrap_or_default(),
            href: format!("/r/{}", repo.id.hex()),
            branch: repo.default_branch.clone(),
            public: repo.public,
            branches: if branches.cut {
                format!("{count}+")
            } else {
                count.to_string()
            },
            clone: format!("lore clone lore://{clone_host}/{}", repo.name),
            device: String::new(),
            settings: repo.manages(),
            access: repo.access(),
            access_tone: match repo.access() {
                "owner" | "admin" => "ok",
                "write" => "accent",
                _ => "plain",
            },
            read_only: !repo.writes(),
            locks: repo.locks,
            merge_requests: None,
            default_branch: repo.default_branch.clone(),
            on: String::new(),
            branch_on: String::new(),
            switch: Vec::new(),
            revision: None,
            tracker_issues: None,
            tracker_docs: None,
            tracker_roadmap: None,
            tracker_settings: None,
            tracker_duplicates: None,
            pin: None,
            marks: None,
        }
    }

    /// The tracker settings page of the repository's project (`/r/<id>/settings/tracker`): the one place that builds it.
    pub(crate) fn tracker_settings_href(&self) -> String {
        format!("{}/settings/tracker", self.href)
    }

    /// Draws the tab links of the repository's linked readable `project`: Issues, Roadmap and Docs for any reader,
    /// and the Issues & Docs and Duplicates settings pages for a signed-in project admin (a signed-out caller is
    /// never admin, [`crate::tracker_pages::project_grants`]).
    pub(crate) fn link_project(&mut self, project: &Project, signed_in: bool) {
        self.tracker_issues = Some(format!("{}/issues", self.href));
        self.tracker_roadmap = Some(format!("{}/roadmap", self.href));
        self.tracker_docs = Some(format!("{}/docs", self.href));
        if crate::tracker_pages::project_grants(project, signed_in, "admin") {
            self.tracker_settings = Some(self.tracker_settings_href());
            self.tracker_duplicates = Some(format!("{}/duplicates", self.tracker_settings_href()));
        }
    }

    /// `route` (`/tree/<path>`, `/history`, empty for the root) of the repository on the page's branch.
    pub(crate) fn link(&self, route: &str) -> String {
        format!("{}{route}{}", self.href, self.on)
    }

    /// [`RepoView::link`] of a `route` that carries a query of its own.
    pub(crate) fn link_with_query(&self, route: &str) -> String {
        format!("{}{route}{}", self.href, self.on.replacen('?', "&", 1))
    }

    /// [`RepoView::link`] on the page's branch, a pinned revision dropped: a History link.
    pub(crate) fn branch_link(&self, route: &str) -> String {
        format!("{}{route}{}", self.href, self.branch_on)
    }

    /// [`RepoView::branch_link`] of a `route` that carries a query of its own.
    pub(crate) fn branch_link_with_query(&self, route: &str) -> String {
        format!("{}{route}{}", self.href, self.branch_on.replacen('?', "&", 1))
    }

    /// The query of a Files tab page pinned to the revision `signature` (`?rev=<hex>`), naming the page's branch
    /// after it for the links back.
    pub(crate) fn pinned_query(&self, signature: &[u8]) -> String {
        format!("?rev={}{}", hex(signature), self.branch_on.replacen('?', "&", 1))
    }
}

/// The Files tab of a repository nothing was pushed to: the Lore CLI commands from login to the
/// first push, as `lore-client/src/cli` parses them.
#[derive(Serialize)]
pub(crate) struct EmptyPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    /// `lore login` takes the server URL as its one positional argument; the CLI dials loreserver
    /// by the clone host and refuses an `https://` URL (docs/reference/lorehub.md, Install and login).
    login: String,
    /// The folder `lore clone` with no path clones into: the URL's last segment. Neither it nor the
    /// clone command is quoted: Swarog's `check_name` (modules/lorehub/src/service.rs), which every
    /// write of a repository name passes, takes only ASCII alphanumerics, `/`, `-`, `_` and `.`,
    /// no empty or dot-leading segment. A folder may start with `-` or be a lone `-`, so `cd` gets
    /// `./` first: `cd -- -` would still go to the previous directory.
    folder: String,
    /// The About panel: the description, topics and date added only.
    about: About,
}

pub(crate) fn empty(user: Option<User>, repo: RepoView, clone_host: &str, about: About) -> EmptyPage {
    EmptyPage {
        about,
        title: repo.name.clone(),
        user,
        login: format!("lore login lore://{clone_host}"),
        folder: repo.name.rsplit('/').next().unwrap_or_default().to_string(),
        repo,
    }
}

/// The revision a bar or a row names.
#[derive(Serialize)]
pub(crate) struct LastChange {
    initials: String,
    author: String,
    message: String,
    number: u64,
    when: String,
    /// The revision's page, when the stream gave its signature.
    href: Option<String>,
}

pub(super) fn last_change(revision: &Revision, now_ms: u64, repo_href: &str, names: &Names) -> LastChange {
    let author = names.of(author_id(revision));
    LastChange {
        href: (!revision.signature.is_empty())
            .then(|| format!("{repo_href}/rev/{}", crate::pages_history::hex(&revision.signature))),
        initials: initials(&author),
        author,
        message: revision.commit_message.clone(),
        number: revision.number,
        when: ago(revision.timestamp, now_ms),
    }
}

/// The revision of this repository that last changed `node`, when the stream attributed it.
pub(crate) fn revision_of<'a>(tree: &'a Tree, node: &TreeNode) -> Option<&'a Revision> {
    if node.last_revision_index == 0 {
        return None;
    }
    tree.revisions
        .iter()
        .find(|r| r.index == node.last_revision_index && r.link_repository_index == 0)
        .and_then(|r| r.revision.as_deref())
}

/// The user id that authored `revision`: `created_by`, else `committed_by`, because loreserver's tree stream leaves
/// `created_by` empty (`revision_tree.rs` `load_attributed_revision` never fills it; tracker SWG-211 asks for the
/// `RevisionInfo` read).
pub(crate) fn author_id(revision: &Revision) -> &str {
    if revision.created_by.is_empty() {
        &revision.committed_by
    } else {
        &revision.created_by
    }
}

/// The authors (user ids) of the revisions `tree` attributes its nodes to: whose names a folder page shows.
pub(crate) fn authors(tree: &Tree) -> impl Iterator<Item = &str> {
    tree.revisions
        .iter()
        .filter(|r| r.link_repository_index == 0)
        .filter_map(|r| r.revision.as_deref())
        .map(author_id)
}

/// The author (user id) of the revision that last changed `node` of `tree`: whose name a file page shows.
pub(crate) fn author_of<'a>(tree: &'a Tree, node: &TreeNode) -> Option<&'a str> {
    revision_of(tree, node).map(author_id)
}

/// Whether `node` is the file or the folder at `path`.
pub(crate) fn is_file_or_folder_at(node: &TreeNode, path: &str) -> bool {
    let kind = node.node_type;
    (kind == NodeType::File as i32 || kind == NodeType::Directory as i32) && node.path == path
}

/// Whether `node` is a `README.md` (any case) file.
fn is_readme(node: &TreeNode) -> bool {
    node.node_type == NodeType::File as i32 && base_name(&node.path).eq_ignore_ascii_case("README.md")
}

/// The node of the file or the folder at `path` in `tree`, a level of its parent folder.
pub(crate) fn file_or_folder_node<'a>(tree: &'a Tree, path: &str) -> Option<&'a TreeNode> {
    tree.listing.entries.iter().find_map(|entry| match entry {
        TreeEntry::Node(node) if is_file_or_folder_at(node, path) => Some(node),
        _ => None,
    })
}

/// The folder's `README.md` (any case) file node.
pub(crate) fn readme_node(tree: &Tree) -> Option<&TreeNode> {
    tree.listing.entries.iter().find_map(|entry| match entry {
        TreeEntry::Node(node) if is_readme(node) => Some(node),
        _ => None,
    })
}

#[derive(Serialize)]
pub(super) struct Crumb {
    name: String,
    href: String,
}

pub(super) fn crumbs(repo: &RepoView, folder: &str) -> Vec<Crumb> {
    let mut out = Vec::new();
    let mut so_far = String::new();
    for segment in folder.split('/').filter(|s| !s.is_empty()) {
        if !so_far.is_empty() {
            so_far.push('/');
        }
        so_far.push_str(segment);
        out.push(Crumb {
            name: segment.to_string(),
            href: repo.link(&format!("/tree/{}", encode_path(&so_far))),
        });
    }
    out
}

#[derive(Serialize)]
struct Row {
    /// "dir", "file" or "link".
    kind: &'static str,
    name: String,
    href: Option<String>,
    /// A link whose repository the stream did not name.
    unnamed_link: bool,
    /// The name the user's repository list gives a link's repository.
    target: Option<String>,
    revision: Option<LastChange>,
    size: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct FilesPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    crumbs: Vec<Crumb>,
    up: Option<String>,
    history: String,
    bar: Option<LastChange>,
    rows: Vec<Row>,
    summary: String,
    cap: &'static str,
    cut: bool,
    readme: Option<String>,
    readme_href: Option<String>,
    readme_name: Option<String>,
    /// The folder has no README to show and its level was read whole, so it has none.
    no_readme: bool,
    /// The folder's level is cut and no README is among its listed entries: the page says the
    /// folder is too large to check for one, as the level past its cut is never searched for it.
    readme_unchecked: bool,
    /// About's "Size on <branch>": the root level's sizes summed (a folder's size counts what is under it), at the
    /// root only and only when that level was read whole.
    size_on: Option<String>,
    /// The About panel's added rows, on the root page only.
    about: Option<About>,
    /// The page that writes a new file into the folder; none for a viewer who may not.
    pub(crate) new_file: Option<String>,
}

/// What a folder page is built from.
pub(crate) struct FolderInput<'a> {
    pub(crate) user: Option<User>,
    pub(crate) repo: RepoView,
    /// The folder's path, empty at the root.
    pub(crate) folder: &'a str,
    pub(crate) tree: &'a Tree,
    /// The repositories the user may read, to name a link's target.
    pub(crate) known: &'a [ListedRepository],
    /// The folder's README node among the listed entries of `tree`.
    pub(crate) readme_node: Option<&'a TreeNode>,
    /// The README's markdown source, when the folder has one and it read as text.
    pub(crate) readme: Option<&'a str>,
    /// The account names of the [`authors`] of `tree`.
    pub(crate) names: &'a Names,
    pub(crate) now_ms: u64,
    /// The About panel's added rows; none below the root.
    pub(crate) about: Option<About>,
}

/// The folder page (`repo-files.html` at the root, `repo-folder.html` below it).
pub(crate) fn files(input: FolderInput<'_>) -> FilesPage {
    let FolderInput {
        user,
        repo,
        folder,
        tree,
        known,
        readme_node,
        readme,
        names,
        now_ms,
        about,
    } = input;
    let mut rows = Vec::new();
    for entry in &tree.listing.entries {
        rows.push(match entry {
            TreeEntry::Node(node) => {
                let is_dir = node.node_type == NodeType::Directory as i32;
                let (kind, route) = if is_dir { ("dir", "tree") } else { ("file", "blob") };
                Row {
                    kind,
                    name: base_name(&node.path).to_string(),
                    href: Some(repo.link(&format!("/{route}/{}", encode_path(&node.path)))),
                    unnamed_link: false,
                    target: None,
                    revision: revision_of(tree, node).map(|r| last_change(r, now_ms, &repo.href, names)),
                    size: Some(size(node.size)),
                }
            }
            // A link mount has no last-change data: its cells stay empty.
            TreeEntry::Link(link) => Row {
                kind: "link",
                name: base_name(&link.path).to_string(),
                href: link.repository.map(|r| format!("/r/{}", r.hex())),
                unnamed_link: link.repository.is_none(),
                target: link
                    .repository
                    .and_then(|r| known.iter().find(|k| k.id == r))
                    .map(|k| k.name.clone()),
                revision: None,
                size: None,
            },
        });
    }
    rows.sort_by_key(|row| row.kind == "file");
    let dirs = rows.iter().filter(|r| r.kind == "dir").count();
    let files = rows.iter().filter(|r| r.kind == "file").count();
    let links = rows.iter().filter(|r| r.kind == "link").count();
    let mut summary = format!("{dirs} {}, {files} {}", plural(dirs, "folder"), plural(files, "file"));
    if links > 0 {
        summary.push_str(&format!(", {links} {}", plural(links, "link")));
    }
    let bar = tree
        .revisions
        .iter()
        .filter(|r| r.link_repository_index == 0)
        .filter_map(|r| r.revision.as_deref())
        .max_by_key(|r| (r.timestamp, r.number))
        .map(|r| last_change(r, now_ms, &repo.href, names));
    let up = (!folder.is_empty()).then(|| match folder.rsplit_once('/') {
        Some((parent, _)) => repo.link(&format!("/tree/{}", encode_path(parent))),
        None => repo.link(""),
    });
    let history = if folder.is_empty() {
        repo.branch_link("/history")
    } else {
        repo.branch_link_with_query(&format!("/history?path={}", encode_path(folder)))
    };
    FilesPage {
        title: repo.name.clone(),
        crumbs: crumbs(&repo, folder),
        up,
        history,
        bar,
        rows,
        summary,
        cap: CAP,
        cut: tree.listing.cut,
        size_on: (folder.is_empty() && !tree.listing.cut).then(|| size(root_size(tree))),
        // A cut level may hold a README past its cut, so only a level read whole says it has none.
        no_readme: readme.is_none() && !tree.listing.cut,
        readme_unchecked: readme_node.is_none() && tree.listing.cut,
        readme: readme.map(|source| crate::markdown::render(source, &repo.href, &repo.on, folder)),
        readme_href: readme_node.map(|n| repo.link(&format!("/blob/{}", encode_path(&n.path)))),
        readme_name: readme_node.map(|n| base_name(&n.path).to_string()),
        about,
        new_file: None,
        user,
        repo,
    }
}

/// The bytes under the nodes of `tree`'s level: a folder node's size is cumulative, so at the root this is the
/// branch's size; a link mount, another repository's content, adds nothing.
fn root_size(tree: &Tree) -> u64 {
    tree.listing.entries.iter().fold(0u64, |sum, entry| match entry {
        TreeEntry::Node(node) => sum.saturating_add(node.size),
        TreeEntry::Link(_) => sum,
    })
}

fn plural(count: usize, word: &str) -> String {
    match (count, word) {
        (1, w) => w.to_string(),
        (_, "folder") => "folders".to_string(),
        (_, "file") => "files".to_string(),
        (_, w) => format!("{w}s"),
    }
}

/// A page that says why there is nothing to show.
#[derive(Serialize)]
pub(crate) struct StatePage {
    title: &'static str,
    user: Option<User>,
    /// "denied" (not found, too large to search) or "err" (unavailable or failed).
    kind: &'static str,
    heading: &'static str,
    detail: Cow<'static, str>,
    /// The kind offers a Retry: [`StatePage::failed_with`] gives it the request's form.
    #[serde(skip)]
    retries: bool,
    /// The Retry form, a GET form to the request's [`RequestTag::retry`]; none for a kind that offers no Retry, a
    /// request a link cannot repeat (a POST), or outside a request.
    retry: Option<RetryForm>,
    /// An unavailable or failed page: the status code and the request id it names (D6, the mockup's error cell).
    failure: Option<Failure>,
    /// A signed-out visitor at a page not found: the Sign in button replaces the links.
    sign_in: bool,
    /// The lock icon and the "Repository" panel head of that state.
    lock: bool,
    /// A branch the repository does not have: the link to its default branch's page.
    default_branch: Option<BranchLink>,
}

/// The D6 pages: not found, retry, error.
pub(crate) fn state(user: Option<User>, kind: StateKind) -> StatePage {
    let signed_out = user.is_none();
    let sign_in = signed_out && matches!(kind, StateKind::NotFound);
    // The mockup's "not found, signed out" cell: a lock icon under a "Repository" panel head.
    let lock = sign_in;
    let (kind, heading, detail, retry): (_, _, Cow<'static, str>, _) = match kind {
        StateKind::NotFound if signed_out => (
            "denied",
            "Not found — sign in to see private repositories",
            "There is no public repository with this name.".into(),
            false,
        ),
        StateKind::NotFound => (
            "denied",
            "Not found",
            "This page does not exist, or you may not read it.".into(),
            false,
        ),
        StateKind::Unavailable => (
            "err",
            "Lore is not answering",
            "The server did not answer in time. Try again in a moment.".into(),
            true,
        ),
        StateKind::Failed => (
            "err",
            "Could not load this page",
            "Try again, or ask a lead if it persists.".into(),
            true,
        ),
        StateKind::CannotServe => (
            "denied",
            "The portal cannot serve this file",
            "This file is stored in a form the portal cannot read. Fetch it with the Lore CLI.".into(),
            false,
        ),
        StateKind::Busy => (
            "err",
            "The server is busy",
            format!(
                "Too many downloads are running right now. Nothing is wrong with the file: try again in {RETRY_SECONDS} \
                 seconds."
            )
            .into(),
            true,
        ),
        StateKind::PastCut => (
            "denied",
            "This folder is too large to search",
            "This folder has too many entries for the portal to search, and this file is not among those it \
             read, so the portal cannot show it.".into(),
            false,
        ),
    };
    StatePage {
        title: heading,
        user,
        kind,
        heading,
        detail,
        retries: retry,
        retry: None,
        failure: None,
        sign_in,
        lock,
        default_branch: None,
    }
}

/// What an error page names of the request that failed: never the error's message.
#[derive(Serialize)]
pub(crate) struct Failure {
    pub(crate) status: u16,
    /// `req:<id>`, the portal's own id of the request; none outside a request (a unit test).
    pub(crate) request_id: Option<String>,
}

impl StatePage {
    /// This page answering `status` for `request`: the status code and request id, and the Retry form to it when the
    /// kind offers one; no Retry for a request a link cannot repeat (a POST).
    pub(crate) fn failed_with(mut self, status: u16, request: Option<RequestTag>) -> Self {
        self = self.retrying(request.as_ref());
        let request_id = request.map(|tag| format!("req:{}", tag.id));
        self.failure = Some(Failure { status, request_id });
        self
    }

    /// This page with the Retry form to `request`, when the kind offers one and a link can repeat it.
    pub(crate) fn retrying(mut self, request: Option<&RequestTag>) -> Self {
        if self.retries {
            self.retry = request.and_then(|tag| tag.retry.as_deref()).map(retry_form);
        }
        self
    }
}

/// The page of a `?branch=` the repository does not have, linking `default`, its default branch's page.
pub(crate) fn unknown_branch(user: Option<User>, default: BranchLink) -> StatePage {
    let heading = "Branch not found";
    StatePage {
        title: heading,
        user,
        kind: "denied",
        heading,
        detail: "This repository has no branch with this name.".into(),
        retries: false,
        retry: None,
        failure: None,
        sign_in: false,
        lock: false,
        default_branch: Some(default),
    }
}

/// The identical 404 page rendered for both private and missing tracker projects.
pub(crate) fn tracker_not_found(user: Option<User>) -> StatePage {
    let heading = "Not found";
    let sign_in = user.is_none();
    StatePage {
        title: heading,
        user,
        kind: "denied",
        heading,
        detail: "This project does not exist, or you may not read it.".into(),
        retries: false,
        retry: None,
        failure: None,
        sign_in,
        lock: false,
        default_branch: None,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum StateKind {
    NotFound,
    Unavailable,
    Failed,
    /// A file not among the first entries of a cut level, and not found in the level's first
    /// [`crate::lore::SCAN_BOUND`] messages or within [`crate::lore::SCAN_TIME`] either: the
    /// folder is too large to search.
    PastCut,
    /// A file stored in a form the portal cannot read, so it cannot serve it raw or as a download.
    CannotServe,
    /// Too many transfers run: a retry after [`RETRY_SECONDS`].
    Busy,
}

pub(crate) use crate::pages_file::{
    file_asset, file_text, lock_view, Asset, FileAssetPage, FileInput, FileTextPage, Lockable,
};

#[cfg(test)]
#[path = "pages_author_tests.rs"]
mod author_tests;
#[cfg(test)]
#[path = "pages_fixtures.rs"]
pub(crate) mod fixtures;
#[cfg(test)]
#[path = "pages_tests.rs"]
mod tests;
