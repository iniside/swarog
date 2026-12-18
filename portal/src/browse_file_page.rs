//! The Files tab's file page, its raw and download routes, and the lock the file page shows.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use axum::Extension;
use lore_wire::lore::thin_client::v1::{NodeType, TreeNode};

use crate::branch_switch::{refused, view_at, Opening};
use crate::file_highlight;
use crate::file_types::{self, Serve};
use crate::gateway::{owned_by, Lock};
use crate::lock_release::{self, Current};
use crate::lore::browse::{not_found, BrowseError};
use crate::lore::content::Content;
use crate::lore::locks::lock_path;
use crate::lore::{Lookup, Tree};
use crate::pages::{self, FileInput, Lockable, StateKind};
use crate::session::Session;
use crate::Portal;

use super::{answer, clean, failed, now_ms, open_files, signed_in, state_page, text, Built, FilesParam, Opened};

pub(super) async fn file(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
) -> Response {
    let Some(path) = clean(&path) else {
        let error = not_found(format_args!("the file path {path:?} is not clean"));
        return failed(&portal, session.as_deref(), &error).await;
    };
    let built: Result<Built, Opening> = async {
        let opened = open_files(&portal, session.as_deref(), &id, &params).await?;
        if let Some(empty) = opened.empty(&portal, session.as_deref()).await {
            return Ok(empty);
        }
        let (tree, node) = match locate(&opened, &path).await? {
            Located::File(tree, node) => (tree, node),
            // A link's text cannot tell a file from a folder, so a README's `[docs](docs)` names a
            // folder as a file: the folder's own page answers it.
            Located::Folder => {
                return Ok(Built::Folder(
                    opened
                        .view(&portal)
                        .link(&format!("/tree/{}", pages::encode_path(&path))),
                ))
            }
        };
        let (tree, node) = (&tree, &node);
        let address = node
            .address
            .clone()
            .ok_or_else(|| BrowseError::Failed("a file node has no address".into()))?;
        let route = format!("/blob/{}", pages::encode_path(&path));
        let shown = match opened.repo.content(address).await? {
            Content::Bytes(bytes) => text(bytes).map_err(|_| ("binary, not diffable as text", true)),
            Content::TooLarge { .. } => Err(("larger than 1 MiB, not shown as text", false)),
            Content::CannotPreview { .. } => Err((
                "not stored in a form the portal can preview (Oodle, or obliterated)",
                false,
            )),
        };
        // An asset page on a branch reads the locks loreserver holds; a pinned page shows no lockbox: a lock is held
        // on a branch, not on a revision. `None` inside: Query failed or ran late.
        let current = match (&shown, &opened.pinned) {
            (Err(_), None) => {
                Some(Current::read(opened.repo.query(opened.branch.id.clone(), Some(&path)), HashMap::new()).await)
            }
            _ => None,
        };
        // One `lorehub.users` read names the author and the holders of other users' locks.
        let viewer = session.as_deref().map(|s| s.user_id.as_str());
        let holders = current
            .iter()
            .flatten()
            .flat_map(|current| current.locks.iter().map(|held| held.owner.as_str()));
        let holders = holders.filter(|owner| viewer.is_none_or(|id| !owned_by(owner, id)));
        let ids: Vec<&str> = pages::author_of(tree, node).into_iter().chain(holders).collect();
        let names = opened.accounts(&portal, session.as_deref()).await.names(ids).await;
        let input = FileInput {
            user: signed_in(&portal, session.as_deref()).await,
            repo: view_at(&opened, &portal, &route),
            path: &path,
            tree,
            node,
            names: &names,
            now_ms: now_ms(),
        };
        let back = input.repo.link(&route);
        let (reason, whole) = match shown {
            Ok(text) => {
                let changed = file_highlight::changed_lines(&opened.repo, tree, node, &path, &text).await;
                return Ok(Built::Text(pages::file_text(input, &text, changed)));
            }
            Err(why) => why,
        };
        let lock = match current {
            None => None,
            Some(current) => {
                let held = match current {
                    Some(current) => Some(queried_locks(&opened, &current, &names)),
                    None => file_locks(&portal, &opened, session.as_deref(), &path).await,
                };
                let view = pages::lock_view(held.as_deref(), &path, viewer, now_ms());
                // Only a signed-in viewer may send a form: the lock routes take the session's token and CSRF token.
                Some(match session.is_some() {
                    true => view.with_forms(Lockable {
                        writes: opened.writes(),
                        manages: opened.manages(),
                        repository: &opened.listed.name,
                        branch: &opened.branch.name,
                        back,
                        banner: lock_release::banner(params.release.as_deref())
                            .or_else(|| lock_release::lock_banner(params.lock.as_deref())),
                    }),
                    false => view,
                })
            }
        };
        Ok(Built::Asset(pages::file_asset(input, reason, lock, whole)))
    }
    .await;
    answer(&portal, session.as_deref(), built).await
}

/// A file path's node in the revision the page of `opened` reads.
enum Located {
    /// The folder level that holds the file, read with attribution, or an empty tree for a file found past the
    /// level's cut, and the file's node.
    File(Tree, TreeNode),
    /// The path names a folder of this repository.
    Folder,
}

/// Finds `path` in the revision the page of `opened` reads. RevisionTree has no exact-node query (a `path_prefix`
/// naming a file is refused), so the file is found in its folder's level, and a cut level is searched on past its
/// cut; a node found there comes without attribution: the search asks for none (Lore::find). Both lookups return
/// only this repository's nodes, so a link mount or a linked node stays Not found.
async fn locate(opened: &Opened<'_>, path: &str) -> Result<Located, BrowseError> {
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let folder = opened.reach(folder).await?;
    let level = opened.level(&folder).await?;
    let in_level = pages::file_or_folder_node(&level, path).cloned();
    let (tree, node) = match in_level {
        Some(node) => (level, node),
        None if !level.listing.cut => return Err(not_found(format_args!("no file {path:?} in its folder"))),
        None => match opened
            .find(&folder, |node| pages::is_file_or_folder_at(node, path))
            .await?
        {
            Lookup::Found(node) => (Tree::default(), node),
            Lookup::Missing => return Err(not_found(format_args!("no file {path:?} in its folder past the cut"))),
            Lookup::TooLarge => return Err(BrowseError::PastCut),
        },
    };
    if node.node_type == NodeType::Directory as i32 {
        return Ok(Located::Folder);
    }
    Ok(Located::File(tree, node))
}

/// The file's content in the browser: text as `text/plain`, never as a page ([`file_types::served`]).
pub(super) async fn raw(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
) -> Response {
    serve(&portal, session.as_deref(), &id, &path, &params, Serve::Raw).await
}

/// The file's content saved under its name.
pub(super) async fn download(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
) -> Response {
    serve(&portal, session.as_deref(), &id, &path, &params, Serve::Download).await
}

/// [`content_of`] with `nosniff` on every answer, the error pages too, so no answer of these routes is sniffed.
async fn serve(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    path: &str,
    params: &FilesParam,
    how: Serve,
) -> Response {
    let mut response = content_of(portal, session, id, path, params, how).await;
    response
        .headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

/// The content of file `path` of repository `id` on the branch or revision `params` names, as the file page reads
/// it, served `how`. A folder, or a repository nothing was pushed to, is Not found; a file the portal cannot read
/// whole (past [`crate::lore::content::CONTENT_CAP`], or stored in a form the portal cannot read) is the state page saying so.
async fn content_of(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    path: &str,
    params: &FilesParam,
    how: Serve,
) -> Response {
    let Some(path) = clean(path) else {
        let error = not_found(format_args!("the file path {path:?} is not clean"));
        return failed(portal, session, &error).await;
    };
    let served: Result<Option<Response>, Opening> = async {
        let opened = open_files(portal, session, id, params).await?;
        if opened.is_empty() {
            return Err(not_found(format_args!("nothing was pushed to repository {id}")).into());
        }
        let node = match locate(&opened, &path).await? {
            Located::File(_, node) => node,
            Located::Folder => return Err(not_found(format_args!("{path:?} is a folder, not a file")).into()),
        };
        let address = node
            .address
            .ok_or_else(|| BrowseError::Failed("a file node has no address".into()))?;
        Ok(match opened.repo.content(address).await? {
            Content::Bytes(bytes) => Some(match text(bytes) {
                Ok(text) => file_types::served(how, pages::base_name(&path), text.into_bytes(), true),
                Err(bytes) => file_types::served(how, pages::base_name(&path), bytes, false),
            }),
            Content::TooLarge { .. } | Content::CannotPreview { .. } => None,
        })
    }
    .await;
    match served {
        Ok(Some(response)) => response,
        Ok(None) => state_page(portal, session, StateKind::CannotServe, StatusCode::NOT_IMPLEMENTED).await,
        Err(opening) => refused(portal, session, opening).await,
    }
}

/// The most `lorehub.locks` pages the file page reads looking for its file's lock.
pub(super) const LOCK_PAGES: usize = 10;

/// The locks on the file page's path loreserver's `Query` answered within [`COUNT_BUDGET`] (`current`), on the branch
/// the page of `opened` reads, so a lock taken or released from the page shows right after its redirect; their
/// holders named by the page's one `lorehub.users` read (`names`), a holder it did not name left unnamed ("Locked"),
/// never shown by id. When `Query` fails or runs late the page walks `lorehub.locks` ([`file_locks`]) instead, which
/// lags a lock or a release until the bridge reconciles.
fn queried_locks(opened: &Opened<'_>, current: &Current, names: &crate::views::Names) -> Vec<Lock> {
    let held = current.locks.iter().filter_map(|held| {
        let resource = held.resource.as_ref()?;
        Some(Lock {
            repository: String::new(),
            repository_name: String::new(),
            branch: opened.branch.name.clone(),
            stale: false,
            path: lock_path(&resource.description).to_string(),
            owner_id: held.owner.clone(),
            owner_handle: names.handle(&held.owner).unwrap_or_default().to_string(),
            locked_at: held.locked_at.as_ref().map(ToString::to_string),
        })
    });
    held.collect()
}

/// The locks on `path` on the branch the page of `opened` reads, read from `lorehub.locks` with [`Opened::bearer`];
/// `None` when the read failed or did not reach the last page.
async fn file_locks(portal: &Portal, opened: &Opened<'_>, session: Option<&Session>, path: &str) -> Option<Vec<Lock>> {
    let token = opened.bearer(session).await;
    let (id, branch) = (&opened.listed.id, &opened.branch.name);
    let mut held = Vec::new();
    let mut cursor = String::new();
    for _ in 0..LOCK_PAGES {
        let page = match portal.gateway.locks(token.as_deref(), id, branch, &cursor).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!("the locks could not be read: {error}");
                return None;
            }
        };
        held.extend(page.locks.into_iter().filter(|lock| lock.path == path));
        if !held.is_empty() || page.next.is_empty() {
            return Some(held);
        }
        cursor = page.next;
    }
    tracing::warn!("lorehub.locks held more than {LOCK_PAGES} pages; the lock of {path:?} is unknown");
    None
}
