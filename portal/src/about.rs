//! The About panel of a repository's root page: the description and topics lorehub keeps, the license file, the
//! newest revision, the date lorehub registered it, who wrote the newest revisions and the languages of its files
//! ([`crate::languages`]). A part with nothing to show,
//! or whose read failed, is left out.

use lore_wire::lore::thin_client::v1::{NodeType, TreeNode};
use lore_wire::urc::model::Revision;
use serde::Serialize;

use crate::languages::Bar;
use crate::lore::{ListedRepository, Tree, TreeEntry};
use crate::merge_request_pages::query_value;
use crate::pages::{base_name, encode_path, rfc3339_ms, RepoView};
use crate::pages_history::date;
use crate::views::{initials, Names};

/// The most recent contributors the panel names.
const MAX_CONTRIBUTORS: usize = 8;

/// The base names, without their extension, that make a root file the license.
const LICENSE_NAMES: [&str; 3] = ["LICENSE", "LICENCE", "COPYING"];

#[derive(Default, Serialize)]
pub(crate) struct About {
    description: String,
    topics: Vec<Link>,
    license: Option<Link>,
    revision: Option<Link>,
    /// "12 Mar 2026".
    added: Option<String>,
    contributors: Vec<Contributor>,
    languages: Option<Bar>,
}

#[derive(Serialize)]
struct Link {
    name: String,
    href: String,
}

#[derive(Serialize)]
struct Contributor {
    initials: String,
    name: String,
}

impl About {
    /// What needs no read of the repository's content: all an empty repository's page shows.
    pub(crate) fn head(listed: &ListedRepository) -> About {
        About {
            description: listed.description.clone().unwrap_or_default(),
            topics: listed
                .topics
                .iter()
                .map(|topic| Link {
                    name: topic.clone(),
                    href: format!("/explore?topic={}", query_value(topic)),
                })
                .collect(),
            added: listed.registered_at.as_deref().and_then(rfc3339_ms).map(date),
            ..About::default()
        }
    }

    /// The panel with the languages bar, when there is one to draw.
    pub(crate) fn with_languages(mut self, languages: Option<Bar>) -> About {
        self.languages = languages;
        self
    }

    /// The root page's panel over the root level `tree` and the newest page of the branch's history.
    pub(crate) fn root(
        listed: &ListedRepository,
        repo: &RepoView,
        tree: &Tree,
        history: &[Revision],
        names: &Names,
    ) -> About {
        About {
            license: license_node(tree).map(|node| Link {
                name: base_name(&node.path).to_string(),
                href: repo.link(&format!("/blob/{}", encode_path(&node.path))),
            }),
            revision: history.first().map(|revision| Link {
                name: format!("rev {}", revision.number),
                href: repo.branch_link("/history"),
            }),
            contributors: authors(history)
                .take(MAX_CONTRIBUTORS)
                .map(|id| {
                    let name = names.of(id);
                    Contributor {
                        initials: initials(&name),
                        name,
                    }
                })
                .collect(),
            ..About::head(listed)
        }
    }
}

/// The distinct authors of `history`, in the order of their newest revision in it.
pub(crate) fn authors(history: &[Revision]) -> impl Iterator<Item = &str> {
    let mut seen = std::collections::HashSet::new();
    history
        .iter()
        .map(|revision| revision.created_by.as_str())
        .filter(move |id| !id.is_empty() && seen.insert(*id))
}

/// The first file of `tree`'s level named as a license (any case), with any extension or none.
fn license_node(tree: &Tree) -> Option<&TreeNode> {
    tree.listing.entries.iter().find_map(|entry| match entry {
        TreeEntry::Node(node) if node.node_type == NodeType::File as i32 => {
            let name = base_name(&node.path);
            let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
            LICENSE_NAMES
                .iter()
                .any(|license| stem.eq_ignore_ascii_case(license))
                .then_some(node)
        }
        _ => None,
    })
}

#[cfg(test)]
#[path = "about_tests.rs"]
mod tests;
