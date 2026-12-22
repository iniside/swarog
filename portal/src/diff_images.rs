//! The images of a diff (D8 of the plan `large-files-media-preview`): the pairs the revision, compare and Files
//! changed pages show before and after instead of reading them, and the image files past the diffed ones, which they
//! link. A side's size comes from a scan of the folder that holds it, so no content is read for a pair. The scans of a
//! page are bounded together ([`FOLDER_SCANS`], [`COUNT_BUDGET`]) and run beside its content reads; a size they did
//! not find is unknown.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use futures::stream::{self, StreamExt as _};
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, TreeNode};
use serde::Serialize;
use tokio::time::Instant;
use tonic::codegen::Bytes;

use crate::browse_pages::COUNT_BUDGET;
use crate::history_pages::{gather, read, READS_AT_ONCE};
use crate::lore::browse::Repo;
use crate::lore::TreeQuery;
use crate::media::{Format, Kind};
use crate::pages::{base_name, encode_path};
use crate::pages_diff::{linked_row, FileDiff, Read, MAX_DIFFS};
use crate::pages_history::hex;
use crate::read_budget;

/// The most folders one page scans for sizes, each once: one for each side of each pair it shows.
const FOLDER_SCANS: usize = 2 * MAX_DIFFS;

/// One side of an image pair.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Picture {
    /// None when the scans of the page did not find it.
    #[serde(skip)]
    pub(crate) size: Option<u64>,
    /// The image's address at the side's revision; none for a side past the size limit.
    src: Option<String>,
    /// The file page of the side at its revision.
    pub(crate) open: String,
    alt: String,
}

/// The path and format of each side of `change`.
struct Pair<'c> {
    before: Option<(&'c str, Format)>,
    after: Option<(&'c str, Format)>,
}

fn image(path: &str) -> Option<(&str, Format)> {
    let path = path.trim_start_matches('/');
    let format = Format::of_name(base_name(path))?;
    (format.kind() == Kind::Image).then_some((path, format))
}

/// `change` as an image pair: every side it has is named as an image.
fn pair(change: &DiffChange) -> Option<Pair<'_>> {
    let from = match change.path_from.as_str() {
        "" => &change.path,
        from => from,
    };
    let side = |present: bool, path| match present {
        true => image(path).map(Some),
        false => Some(None),
    };
    let before = side(change.action() != Action::Add && change.content_from.is_some(), from)?;
    let after = side(
        change.action() != Action::Delete && change.content_to.is_some(),
        &change.path,
    )?;
    (before.is_some() || after.is_some()).then_some(Pair { before, after })
}

/// What a page read of its changed files.
pub(crate) struct Files {
    /// Both sides of each of the first [`MAX_DIFFS`] files, up to the one the deadline stopped at.
    pub(crate) reads: Vec<(Read, Read)>,
    /// The deadline passed before every one of them was read.
    pub(crate) late: bool,
    /// The rows of the image pairs past them.
    pub(crate) linked: Vec<FileDiff>,
}

/// Reads the `changes` between the revisions `from` and `to` until `deadline`: an image pair by its names and sizes,
/// any other file by its content. `sized` is how many of the changes, from the first, the page shows sizes or rows of;
/// when every change is diffed all are sized, for the binary totals.
pub(crate) async fn read_files(
    repo: &Repo<'_>,
    (from, to): (&Bytes, &Bytes),
    changes: &[&DiffChange],
    sized: usize,
    deadline: Instant,
) -> Files {
    let sides = Sides { repo, from, to };
    let sized = match changes.len() <= MAX_DIFFS {
        true => changes,
        false => &changes[..sized.min(changes.len())],
    };
    // Collected first: a lazy iterator held across the awaits would make the handler not Send.
    let contents: Vec<_> = changes
        .iter()
        .take(MAX_DIFFS)
        .map(|change| sides.contents(change))
        .collect();
    let ((mut reads, late), sizes) = tokio::join!(gather(contents, deadline), sides.sizes(sized, deadline));
    for (change, read) in changes.iter().zip(&mut reads) {
        if let Some(pair) = pair(change) {
            *read = sides.pictures(&pair, &sizes);
        }
    }
    let past = sized.iter().skip(MAX_DIFFS);
    let linked = past.filter_map(|change| {
        let (before, after) = sides.pictures(&pair(change)?, &sizes);
        Some(linked_row(change, &before, &after))
    });
    Files {
        reads,
        late,
        linked: linked.collect(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Before,
    After,
}

type Sizes = HashMap<(Side, String), u64>;

/// The files wanted of one folder of one side's revision.
struct Folder<'c> {
    side: Side,
    path: &'c str,
    files: HashSet<&'c str>,
}

/// The folders that hold the sides of the image pairs among `changes`, in their order, at most [`FOLDER_SCANS`].
fn folders<'c>(changes: &[&'c DiffChange]) -> Vec<Folder<'c>> {
    let mut folders: Vec<Folder<'c>> = Vec::new();
    let mut at = HashMap::new();
    for pair in changes.iter().filter_map(|change| pair(change)) {
        for (side, file) in [(Side::Before, pair.before), (Side::After, pair.after)] {
            let Some((file, _)) = file else { continue };
            let path = file.rsplit_once('/').map_or("", |(folder, _)| folder);
            let known = at.get(&(side, path)).copied();
            let index = match known {
                Some(index) => index,
                None if folders.len() == FOLDER_SCANS => continue,
                None => {
                    at.insert((side, path), folders.len());
                    folders.push(Folder {
                        side,
                        path,
                        files: HashSet::new(),
                    });
                    folders.len() - 1
                }
            };
            folders[index].files.insert(file);
        }
    }
    folders
}

/// The two revisions a diff goes between.
struct Sides<'r, 'a> {
    repo: &'r Repo<'a>,
    from: &'r Bytes,
    to: &'r Bytes,
}

impl Sides<'_, '_> {
    fn revision(&self, side: Side) -> &Bytes {
        match side {
            Side::Before => self.from,
            Side::After => self.to,
        }
    }

    /// The content of both sides of `change`; nothing of an image pair.
    async fn contents(&self, change: &DiffChange) -> (Read, Read) {
        if pair(change).is_some() {
            return (Read::None, Read::None);
        }
        tokio::join!(
            read(self.repo, change.content_from.as_ref()),
            read(self.repo, change.content_to.as_ref())
        )
    }

    /// The sizes of the image pairs among `changes` found within [`COUNT_BUDGET`] and half the time left until
    /// `deadline`, so that the page's other reads keep the rest.
    async fn sizes(&self, changes: &[&DiffChange], deadline: Instant) -> Sizes {
        let found = Mutex::new(Sizes::new());
        let now = Instant::now();
        let budget = COUNT_BUDGET.min(deadline.saturating_duration_since(now) / 2);
        let scans: Vec<_> = folders(changes)
            .into_iter()
            .map(|folder| self.scan(folder, &found))
            .collect();
        let all = stream::iter(scans).buffer_unordered(READS_AT_ONCE).collect::<Vec<()>>();
        if tokio::time::timeout_at(now + budget, all).await.is_err() {
            read_budget::late("the sizes of the diffed images", budget);
        }
        found.into_inner().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads `folder` as one stream until each of its files is `found`.
    async fn scan(&self, folder: Folder<'_>, found: &Mutex<Sizes>) {
        let query = TreeQuery {
            revision: self.revision(folder.side).clone(),
            path_prefix: (!folder.path.is_empty()).then(|| folder.path.to_string()),
            last_revision: false,
        };
        let left = AtomicUsize::new(folder.files.len());
        let last = |node: &TreeNode| {
            if node.node_type != NodeType::File as i32 || !folder.files.contains(node.path.as_str()) {
                return false;
            }
            let mut found = found.lock().unwrap_or_else(PoisonError::into_inner);
            found.insert((folder.side, node.path.clone()), node.size);
            left.fetch_sub(1, Ordering::Relaxed) == 1
        };
        if let Err(error) = self.repo.find(query, last).await {
            read_budget::failed("the sizes of the diffed images of a folder", &error);
        }
    }

    fn pictures(&self, pair: &Pair<'_>, sizes: &Sizes) -> (Read, Read) {
        let read = |side, file: Option<(&str, Format)>| {
            file.map_or(Read::None, |(path, format)| {
                let size = sizes.get(&(side, path.to_string())).copied();
                Read::Image(self.picture(path, format, side, size))
            })
        };
        (read(Side::Before, pair.before), read(Side::After, pair.after))
    }

    fn picture(&self, path: &str, format: Format, side: Side, size: Option<u64>) -> Picture {
        let revision = hex(self.revision(side));
        let (repo, at) = (self.repo.href(), format!("{}?rev={revision}", encode_path(path)));
        let shown = !size.is_some_and(|size| format.too_large(size));
        let which = match side {
            Side::Before => "before",
            Side::After => "after",
        };
        Picture {
            size,
            src: shown.then(|| format!("{repo}/media/{at}")),
            open: format!("{repo}/blob/{at}"),
            alt: format!("{path} {which}"),
        }
    }
}

#[cfg(test)]
#[path = "diff_images_tests.rs"]
mod tests;
