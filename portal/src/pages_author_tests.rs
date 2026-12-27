//! Whose name a folder bar, a row and a file header show: `created_by`, else `committed_by`, else "unknown user".

use super::fixtures::*;
use super::*;
use crate::pages;
use crate::views::UNKNOWN_USER;
use lore_wire::lore::thin_client::v1::TreeRevision;

const COMMITTER: &str = "dana.c";
const CREATOR: &str = "diego.r";

fn attributed(index: u32, number: u64, created_by: &str, committed_by: &str) -> TreeRevision {
    let mut revision = revision(index, number, created_by, "change", 1000 * (20 - number));
    revision.revision.as_mut().unwrap().committed_by = committed_by.to_string();
    revision
}

/// Three files, each last changed by a revision: created_by empty (newest), both set, both empty.
fn attributed_tree() -> Tree {
    let mut tree = tree(
        vec![
            node("a.txt", NodeType::File, 1, 1),
            node("b.txt", NodeType::File, 1, 2),
            node("c.txt", NodeType::File, 1, 3),
        ],
        false,
    );
    tree.revisions = vec![
        attributed(1, 9, "", COMMITTER),
        attributed(2, 8, CREATOR, COMMITTER),
        attributed(3, 7, "", ""),
    ];
    tree
}

fn names() -> Names {
    Names::answered(&[(COMMITTER, "Dana#1"), (CREATOR, "Diego#2")])
}

#[test]
fn the_bar_a_row_and_the_file_header_name_the_committer_when_created_by_is_empty() {
    let known = [repo(1, "ashfall-game", "game")];
    let tree = attributed_tree();
    let names = names();
    let mut input = folder_input(&tree, "", &known, None);
    input.names = &names;
    let page = serde_json::to_value(pages::files(input)).unwrap();
    assert_eq!(page["bar"]["author"], "Dana#1");
    let authors: Vec<_> = page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["revision"]["author"].clone())
        .collect();
    assert_eq!(authors, ["Dana#1", "Diego#2", UNKNOWN_USER]);

    let node = file_or_folder_node(&tree, "a.txt").unwrap();
    let input = FileInput {
        user: user(),
        repo: view(&known[0]),
        path: "a.txt",
        tree: &tree,
        node,
        names: &names,
        now_ms: NOW,
    };
    let header = serde_json::to_value(pages::file_text(input, "x\n", None, false)).unwrap();
    assert_eq!(header["last"]["author"], "Dana#1");
}

#[test]
fn the_ids_asked_for_are_the_ids_shown() {
    let tree = attributed_tree();
    assert_eq!(authors(&tree).collect::<Vec<_>>(), [COMMITTER, CREATOR, ""]);
    assert_eq!(
        author_of(&tree, file_or_folder_node(&tree, "a.txt").unwrap()),
        Some(COMMITTER)
    );
    assert_eq!(
        author_of(&tree, file_or_folder_node(&tree, "b.txt").unwrap()),
        Some(CREATOR)
    );
}
