//! The file page view models (text and asset), the lock box and how each is built from the folder level that holds the file.

use serde::Serialize;

use crate::assets;
use crate::file_types;
use crate::gateway::{is_mine, Lock};
use crate::lore::Tree;
use crate::manage_pages::Banner;
use crate::media::{Format, Kind};
use crate::pages::{
    ago, base_name, crumbs, encode_path, last_change, revision_of, rfc3339_ms, size, Crumb, LastChange, RepoView,
};
use crate::views::{Names, User};
use lore_wire::lore::thin_client::v1::TreeNode;

#[derive(Serialize)]
pub(crate) struct LockView {
    /// "free", "mine", "other" or "unknown" (the locks could not be read).
    state: &'static str,
    /// The owner's handle; empty when it has none, shown as a bare "Locked".
    owner: String,
    since: Option<String>,
    /// The Lock and Release forms the viewer may send ([`LockView::with_forms`]); none draws no button.
    forms: Option<LockForms>,
}

/// The lockbox's forms on a branch head page, as the viewer's access allows them. loreserver checks each again.
#[derive(Serialize)]
pub(crate) struct LockForms {
    /// Lock: the file is not locked and the viewer has write.
    lock: bool,
    /// Release: the viewer has write, and holds the lock or is an admin or owner (another user's lock).
    release: bool,
    /// Why a signed-in viewer without write sees no Lock: "You have read access to <repository>, …".
    note: Option<String>,
    /// The branch's name the forms send.
    branch: String,
    /// The page the forms come back to.
    back: String,
    /// Why the last Lock or Release from this page did not happen.
    banner: Option<Banner>,
}

/// What the lockbox's forms are drawn from: the signed-in viewer's access to the repository and the page.
pub(crate) struct Lockable<'a> {
    pub(crate) writes: bool,
    pub(crate) manages: bool,
    pub(crate) repository: &'a str,
    pub(crate) branch: &'a str,
    pub(crate) back: String,
    pub(crate) banner: Option<Banner>,
}

impl LockView {
    /// `self` with the forms `viewer` may send on it; an unknown lock state offers neither.
    pub(crate) fn with_forms(mut self, viewer: Lockable<'_>) -> LockView {
        let lock = viewer.writes && self.state == "free";
        let release = viewer.writes && (self.state == "mine" || (self.state == "other" && viewer.manages));
        let note = (!viewer.writes && self.state == "free").then(|| {
            format!(
                "You have read access to {}, so you cannot lock files.",
                viewer.repository
            )
        });
        self.forms = Some(LockForms {
            lock,
            release,
            note,
            branch: viewer.branch.to_string(),
            back: viewer.back,
            banner: viewer.banner,
        });
        self
    }
}

/// The lock on the file at `path` among `held`, read only; `None` held list means it could not be read.
/// Lore locks a file by its path (lore-revision `lock::util::assemble_resource_for_path`), never by
/// its content. "mine" compares the owner with `user_id`, the session's, never with a handle; the
/// owner shown is the handle alone, never the id (`lorehub.publicLocks` answers none).
pub(crate) fn lock_view(held: Option<&[Lock]>, path: &str, user_id: Option<&str>, now_ms: u64) -> LockView {
    let Some(held) = held else {
        return LockView {
            state: "unknown",
            owner: String::new(),
            since: None,
            forms: None,
        };
    };
    match held.iter().find(|l| l.path == path) {
        None => LockView {
            state: "free",
            owner: String::new(),
            since: None,
            forms: None,
        },
        Some(lock) => LockView {
            state: if user_id.is_some_and(|id| is_mine(lock, id)) {
                "mine"
            } else {
                "other"
            },
            owner: lock.owner_handle.clone(),
            since: lock.locked_at.as_deref().and_then(rfc3339_ms).map(|at| ago(at, now_ms)),
            forms: None,
        },
    }
}

#[derive(Serialize)]
pub(crate) struct FileTextPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    crumbs: Vec<Crumb>,
    name: String,
    path: String,
    history: String,
    last: Option<LastChange>,
    lines: Vec<TextLine>,
    /// Some line is marked changed: the footer says what the marks mean.
    highlighted: bool,
    size: String,
    /// The language of the file's extension ([`file_types::type_of`]); none for one the table does not hold.
    language: Option<&'static str>,
    /// This page, the Raw switch's Code side.
    code: String,
    raw: String,
    download: String,
    /// The page that changes the file; none for a viewer who may not, or a file it does not take.
    edit: Option<String>,
    /// The page that deletes the file; none for a viewer who may not.
    pub(crate) delete: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct FileAssetPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    crumbs: Vec<Crumb>,
    name: String,
    path: String,
    history: String,
    last: Option<LastChange>,
    kind: String,
    /// The image or the player; none draws the No preview box.
    media: Option<MediaView>,
    /// The file's type, and why it is not shown when it is not: "Unreal level · binary, not diffable as text".
    type_line: String,
    size: String,
    hash: String,
    /// None on a page pinned to a revision: a lock is held on a branch, not on a revision.
    lock: Option<LockView>,
    /// None when the portal cannot read the content whole (past the content cap, or stored in a form the portal cannot read).
    download: Option<String>,
    /// The page that deletes the file; none for a viewer who may not.
    pub(crate) delete: Option<String>,
}

/// The image or the player of a file page.
#[derive(Serialize)]
pub(crate) struct MediaView {
    kind: Kind,
    src: String,
    /// The script that draws a model; none for the other kinds.
    viewer: Option<&'static str>,
}

/// What an asset page draws of its file.
pub(crate) enum Asset<'a> {
    /// The file itself, read at the revision with this signature.
    Media(Format, &'a [u8]),
    /// No preview, with the reason; `served` says the portal can serve the file's bytes.
    Hidden { reason: &'a str, served: bool },
}

/// The address of the file `path` for an image or a player: at a revision, not on a branch, so that the bytes behind
/// one address never change.
pub(crate) fn media_link(repo: &RepoView, path: &str, revision: &[u8]) -> String {
    format!(
        "{}/media/{}{}",
        repo.href,
        encode_path(path),
        repo.pinned_query(revision)
    )
}

/// What a file page is built from.
pub(crate) struct FileInput<'a> {
    pub(crate) user: Option<User>,
    pub(crate) repo: RepoView,
    pub(crate) path: &'a str,
    /// The folder level that holds the file, read with attribution.
    pub(crate) tree: &'a Tree,
    pub(crate) node: &'a TreeNode,
    /// The account name of the file's [`author_of`].
    pub(crate) names: &'a Names,
    pub(crate) now_ms: u64,
}

impl FileInput<'_> {
    fn parts(&self) -> (Vec<Crumb>, String, String, Option<LastChange>) {
        let folder = self.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let history = self
            .repo
            .branch_link_with_query(&format!("/history?path={}", encode_path(self.path)));
        let last = revision_of(self.tree, self.node).map(|r| last_change(r, self.now_ms, &self.repo.href, self.names));
        (
            crumbs(&self.repo, folder),
            base_name(self.path).to_string(),
            history,
            last,
        )
    }

    /// The link to `route` (`/blob`, `/raw`, `/download`) of the file, on the page's branch or pinned revision.
    fn file_link(&self, route: &str) -> String {
        self.repo.link(&format!("{route}/{}", encode_path(self.path)))
    }
}

/// One line of a text file page; `changed` marks a line the file's latest revision changed.
#[derive(Serialize)]
pub(crate) struct TextLine {
    text: String,
    changed: bool,
}

/// The text file page: `text` split into lines, no attribution column; `changed` marks, by line index, the lines the
/// file's latest revision changed ([`crate::file_highlight`]), none when it is None; `edit` offers Edit.
pub(crate) fn file_text(input: FileInput<'_>, text: &str, changed: Option<Vec<bool>>, edit: bool) -> FileTextPage {
    let (crumbs, name, history, last) = input.parts();
    let changed = changed.unwrap_or_default();
    let lines: Vec<TextLine> = text
        .lines()
        .enumerate()
        .map(|(i, line)| TextLine {
            text: line.to_string(),
            changed: changed.get(i).copied().unwrap_or(false),
        })
        .collect();
    FileTextPage {
        title: name.clone(),
        highlighted: lines.iter().any(|line| line.changed),
        lines,
        size: size(input.node.size),
        language: file_types::type_of(&name),
        code: input.file_link("/blob"),
        raw: input.file_link("/raw"),
        download: input.file_link("/download"),
        edit: edit.then(|| input.file_link("/edit")),
        delete: None,
        path: input.path.to_string(),
        crumbs,
        name,
        history,
        last,
        user: input.user,
        repo: input.repo,
    }
}

/// The asset file page: the image, the player, the model's box or none of them, metadata and the lock state; no lock state on a page pinned
/// to a revision.
pub(crate) fn file_asset(input: FileInput<'_>, asset: Asset<'_>, lock: Option<LockView>) -> FileAssetPage {
    let (crumbs, name, history, last) = input.parts();
    let type_name = file_types::type_of(&name).unwrap_or("File");
    let (media, type_line, served) = match asset {
        Asset::Media(format, revision) => {
            let src = media_link(&input.repo, input.path, revision);
            let kind = format.kind();
            let viewer = (kind == Kind::Model).then(assets::viewer_path);
            (Some(MediaView { kind, src, viewer }), type_name.to_string(), true)
        }
        Asset::Hidden { reason, served } => (None, format!("{type_name} · {reason}"), served),
    };
    FileAssetPage {
        title: name.clone(),
        media,
        type_line,
        download: served.then(|| input.file_link("/download")),
        kind: name.rsplit_once('.').map_or("file", |(_, ext)| ext).to_string(),
        size: size(input.node.size),
        hash: input
            .node
            .address
            .as_ref()
            .map(|a| a.hash.iter().map(|b| format!("{b:02x}")).collect())
            .unwrap_or_default(),
        path: input.path.to_string(),
        crumbs,
        name,
        history,
        last,
        lock,
        delete: None,
        user: input.user,
        repo: input.repo,
    }
}

#[cfg(test)]
#[path = "pages_file_tests.rs"]
mod tests;
