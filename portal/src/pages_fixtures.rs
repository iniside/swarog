//! The shared fixtures of the browse view-model tests: fake repositories, trees and inputs, and the page render.

use lore_wire::lore::model::v1::{Address, Branch};
use lore_wire::lore::thin_client::v1::{NodeType, Revision, TreeNode, TreeRevision};
use tonic::codegen::Bytes;

use super::*;
use crate::lore::RepositoryId;
use crate::views::Views;

/// The fixtures' authors, each named by `lorehub.users` as its id.
pub(crate) static AUTHORS: std::sync::LazyLock<Names> =
    std::sync::LazyLock::new(|| Names::answered(&[("diego.r", "diego.r")]));

pub(crate) const NOW: u64 = 1_800_000_000_000;
/// The signed-in user's id.
pub(crate) const USER: &str = "user-7";

pub(crate) fn views() -> Views {
    Views::new(Some("emberline-prod")).unwrap()
}

/// The page with minijinja's `&#x2f;` (its escape of a slash) read back as the slash it means.
pub(crate) fn render(name: &str, model: &impl serde::Serialize) -> String {
    views().render(name, model).unwrap().replace("&#x2f;", "/")
}

pub(crate) fn user() -> Option<User> {
    Some(User::new("aiko.tanaka", "csrf-token"))
}

pub(crate) fn id(n: u8) -> RepositoryId {
    RepositoryId([n; 16])
}

pub(crate) fn repo(n: u8, name: &str, description: &str) -> ListedRepository {
    ListedRepository {
        id: id(n),
        name: name.to_string(),
        description: Some(description.to_string()),
        topics: Vec::new(),
        registered_at: None,
        default_branch: "main".to_string(),
        public: false,
        actions: Vec::new(),
        last_push_at: None,
        last_push_handle: None,
        locks: None,
        stars: 0,
        watchers: 0,
    }
}

pub(crate) fn branches(count: usize, cut: bool) -> Listing<Branch> {
    Listing {
        entries: vec![Branch::default(); count],
        cut,
    }
}

pub(crate) fn view(repo: &ListedRepository) -> RepoView {
    RepoView::new(repo, &branches(23, false), "lore.emberline.gg")
}

pub(crate) fn node(path: &str, kind: NodeType, size: u64, revision: u32) -> TreeEntry {
    TreeEntry::Node(TreeNode {
        path: path.to_string(),
        node_type: kind as i32,
        address: Some(Address {
            hash: Bytes::from_static(&[0x7e, 0x1f, 0xa0]),
            context: Bytes::new(),
        }),
        size,
        last_revision_index: revision,
        ..Default::default()
    })
}

pub(crate) fn revision(index: u32, number: u64, author: &str, message: &str, age_ms: u64) -> TreeRevision {
    TreeRevision {
        index,
        link_repository_index: 0,
        revision: Some(Box::new(Revision {
            number,
            created_by: author.to_string(),
            commit_message: message.to_string(),
            timestamp: NOW - age_ms,
            ..Default::default()
        })),
    }
}

pub(crate) fn tree(entries: Vec<TreeEntry>, cut: bool) -> Tree {
    Tree {
        listing: Listing { entries, cut },
        revisions: vec![
            revision(1, 42, "diego.r", "Frostreach: north gate <blockout>", 6 * 60_000),
            revision(2, 40, "jonas.l", "Describe layout", 4 * 86_400_000),
        ],
    }
}

pub(crate) fn folder_input<'a>(
    tree: &'a Tree,
    folder: &'a str,
    known: &'a [ListedRepository],
    readme: Option<&'a str>,
) -> FolderInput<'a> {
    let readme_node = crate::pages::readme_node(tree);
    FolderInput {
        about: None,
        user: user(),
        repo: view(&known[0]),
        folder,
        tree,
        known,
        readme_node,
        readme,
        names: &AUTHORS,
        now_ms: NOW,
    }
}
