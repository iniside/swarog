//! Render tests of the file pages and the lock box over fake data.

use super::*;
use crate::gateway::Lock;
use crate::lore::{ListedRepository, TreeEntry};
use crate::pages;
use crate::pages::fixtures::*;
use lore_wire::lore::thin_client::v1::NodeType;

fn file_input<'a>(tree: &'a Tree, node: &'a TreeNode, path: &'a str, known: &'a [ListedRepository]) -> FileInput<'a> {
    FileInput {
        user: user(),
        repo: view(&known[0]),
        path,
        tree,
        node,
        names: &AUTHORS,
        now_ms: NOW,
    }
}

fn first_node(tree: &Tree) -> &TreeNode {
    match &tree.listing.entries[0] {
        TreeEntry::Node(node) => node,
        TreeEntry::Link(_) => unreachable!(),
    }
}

#[test]
fn the_text_file_page_numbers_and_escapes_lines_and_has_no_attribution_column() {
    let known = [repo(1, "ashfall-game", "game")];
    let tree = tree(vec![node("Source/a<b>.cpp", NodeType::File, 4700, 1)], false);
    let input = file_input(&tree, first_node(&tree), "Source/a<b>.cpp", &known);
    let model = pages::file_text(input, "int x = 1 < 2;\n\nreturn;\n", None, false);
    let page = render("file-text.html", &model);
    assert!(
        page.contains(r#"<td class="ln">1</td><td class="src">int x = 1 &lt; 2;</td>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<td class="ln">3</td><td class="src">return;</td>"#),
        "{page}"
    );
    assert!(
        page.contains("C++ · 3 lines · 4.6 KB") && page.contains("a&lt;b&gt;.cpp"),
        "{page}"
    );
    let file = format!("/r/{}/raw/Source/a%3Cb%3E.cpp", id(1).hex());
    assert!(page.contains(&format!(r#"<a href="{file}">Raw</a>"#)), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="btn sm" href="{}">Download</a>"#,
            file.replace("raw", "download")
        )),
        "{page}"
    );
    assert!(
        page.contains(r#"<button class="btn sm" type="button" data-copy="Source/a&lt;b&gt;.cpp">Copy path</button>"#),
        "{page}"
    );
    assert!(page.contains("rev:42") && page.contains("diego.r"), "{page}");
    assert!(
        !page.contains(r#"class="att""#) && !page.contains("attribution") && !page.contains("<script>"),
        "{page}"
    );
    assert!(
        !page.contains(r#"class="hl""#) && !page.contains("Highlighted lines"),
        "no highlight: {page}"
    );
}

#[test]
fn the_text_file_page_marks_the_changed_lines_and_says_what_the_marks_mean() {
    let known = [repo(1, "ashfall-game", "game")];
    let tree = tree(vec![node("a.txt", NodeType::File, 12, 1)], false);
    let input = file_input(&tree, first_node(&tree), "a.txt", &known);
    let page = render(
        "file-text.html",
        &pages::file_text(input, "one\ntwo\nthree\n", Some(vec![false, true, false]), false),
    );
    assert!(
        page.contains(r#"<tr><td class="ln">1</td><td class="src">one</td></tr>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<tr class="hl"><td class="ln">2</td><td class="src">two</td></tr>"#),
        "{page}"
    );
    assert_eq!(page.matches(r#"class="hl""#).count(), 1, "{page}");
    assert!(
        page.contains("Highlighted lines changed in the latest revision for this file."),
        "{page}"
    );
    // Marks that mark nothing draw no footer.
    let input = file_input(&tree, first_node(&tree), "a.txt", &known);
    let page = render(
        "file-text.html",
        &pages::file_text(input, "one\n", Some(vec![false]), false),
    );
    assert!(!page.contains("Highlighted lines"), "{page}");
}

#[test]
fn the_asset_page_shows_metadata_and_the_lock_state_without_a_lock_button() {
    let known = [repo(1, "ashfall-game", "game")];
    let tree = tree(
        vec![node("Content/Frost<1>.umap", NodeType::File, 96_400_000, 1)],
        false,
    );
    let node = first_node(&tree);
    let path = "Content/Frost<1>.umap";
    let held = |owner_id: &str, owner_handle: &str| Lock {
        repository: String::new(),
        repository_name: String::new(),
        branch: "main".to_string(),
        stale: false,
        path: path.to_string(),
        owner_id: owner_id.to_string(),
        owner_handle: owner_handle.to_string(),
        locked_at: Some("2027-01-15T01:00:00.000000Z".to_string()),
    };
    let render_lock = |lock: Option<LockView>| {
        let input = file_input(&tree, node, path, &known);
        let asset = Asset::Hidden {
            reason: "binary, not diffable as text",
            served: true,
        };
        let model = pages::file_asset(input, asset, lock);
        render("file-asset.html", &model)
    };
    let render = |lock: LockView| render_lock(Some(lock));
    let free = render(pages::lock_view(Some(&[]), path, Some(USER), NOW));
    assert!(
        free.contains("Not locked") && free.contains("Frost&lt;1&gt;.umap") && free.contains("91.9 MB"),
        "{free}"
    );
    assert!(
        free.contains("7e1fa0")
            && free.contains("rev:42")
            && free.contains("Unreal level · binary, not diffable as text"),
        "{free}"
    );
    let download = format!("/r/{}/download/Content/Frost%3C1%3E.umap", id(1).hex());
    assert!(
        free.contains(&format!(r#"<a class="btn sm" href="{download}">Download</a>"#)),
        "{free}"
    );
    let copy = r#"<button class="btn sm" type="button" data-copy="Content/Frost&lt;1&gt;.umap">Copy path</button>"#;
    assert!(free.contains(copy), "{free}");
    // The two-column grid: the asset panel on the left, the sidebar column on the right.
    let grid = free.find(r#"<div class="grid g-21">"#).expect("grid");
    assert!(grid < free.find(r#"<div class="asset">"#).unwrap(), "{free}");
    assert!(
        free[free.find(r#"<div class="asset">"#).unwrap()..].contains(r#"<div class="stack"></div>"#),
        "{free}"
    );
    let other = render(pages::lock_view(
        Some(&[held("user-9", "marta<k>")]),
        path,
        Some(USER),
        NOW,
    ));
    assert!(
        other.contains("Locked by marta&lt;k&gt;") && other.contains("Since 7 h ago"),
        "{other}"
    );
    let no_handle = render(pages::lock_view(Some(&[held("operator-x", "")]), path, Some(USER), NOW));
    assert!(
        no_handle.contains("<b>Locked</b>") && !no_handle.contains("operator-x"),
        "{no_handle}"
    );
    let mine = render(pages::lock_view(
        Some(&[held(USER, "aiko.tanaka")]),
        path,
        Some(USER),
        NOW,
    ));
    assert!(
        mine.contains("Locked by you") && mine.contains("lockbox mine"),
        "{mine}"
    );
    let unknown = render(pages::lock_view(None, path, Some(USER), NOW));
    assert!(unknown.contains("Lock state unavailable"), "{unknown}");
    // A page pinned to a revision has no lock to show: no lockbox at all.
    let pinned = render_lock(None);
    assert!(
        !pinned.contains("lockbox") && !pinned.contains("Not locked") && pinned.contains(copy),
        "{pinned}"
    );
    for page in [&free, &other, &no_handle, &mine, &unknown] {
        assert!(!page.contains("<button") || !page.contains("Lock</button>"), "{page}");
        assert!(
            !page.contains("Release lock") && !page.contains("Ask to release"),
            "{page}"
        );
    }
}

#[test]
fn the_lockbox_offers_lock_to_a_writer_release_to_the_holder_or_an_admin_and_tells_a_reader_why_not() {
    let known = [repo(1, "ashfall-game", "game")];
    let tree = tree(vec![node("hero.psd", NodeType::File, 3, 1)], false);
    let node = first_node(&tree);
    let held = |owner_id: &str| Lock {
        repository: String::new(),
        repository_name: String::new(),
        branch: "main".to_string(),
        stale: false,
        path: "hero.psd".to_string(),
        owner_id: owner_id.to_string(),
        owner_handle: "marta.k".to_string(),
        locked_at: None,
    };
    let page = |locks: Option<&[Lock]>, writes: bool, manages: bool, banner: Option<crate::manage_pages::Banner>| {
        let viewer = pages::Lockable {
            writes,
            manages,
            repository: "ashfall-game",
            branch: "feat/x",
            back: "/back".to_string(),
            banner,
        };
        let lock = pages::lock_view(locks, "hero.psd", Some(USER), NOW).with_forms(viewer);
        render(
            "file-asset.html",
            &pages::file_asset(
                file_input(&tree, node, "hero.psd", &known),
                Asset::Hidden {
                    reason: "binary",
                    served: true,
                },
                Some(lock),
            ),
        )
    };
    let lock_form = r#"/locks/lock" style="margin: 0">"#;
    let release_form = r#"/locks/release" style="margin: 0">"#;
    let free = page(Some(&[]), true, false, None);
    assert!(
        free.contains(lock_form) && free.contains("Lock it before you edit") && !free.contains(release_form),
        "{free}"
    );
    assert!(
        free.contains(r#"name="branch" value="feat/x""#) && free.contains(r#"name="back" value="/back""#),
        "{free}"
    );
    let reader = page(Some(&[]), false, true, None);
    assert!(
        !reader.contains(lock_form)
            && reader.contains("You have read access to ashfall-game, so you cannot lock files."),
        "{reader}"
    );
    let mine = page(Some(&[held(USER)]), true, false, None);
    assert!(mine.contains(release_form) && !mine.contains(lock_form), "{mine}");
    assert!(
        !page(Some(&[held(USER)]), false, true, None).contains(release_form),
        "release needs write"
    );
    assert!(
        !page(Some(&[held("user-9")]), true, false, None).contains(release_form),
        "another user's lock needs an admin"
    );
    assert!(
        page(Some(&[held("user-9")]), true, true, None).contains(release_form),
        "an admin releases another user's lock"
    );
    let unknown = page(None, true, true, None);
    assert!(
        !unknown.contains(lock_form) && !unknown.contains(release_form) && !unknown.contains("read access"),
        "{unknown}"
    );
    let refused = page(
        Some(&[]),
        true,
        false,
        crate::lock_release::lock_banner(Some("refused")),
    );
    assert!(
        refused.contains(r#"<div class="banner err""#) && refused.contains("Lore refused to lock the file."),
        "{refused}"
    );
    assert!(
        crate::lock_release::lock_banner(Some("other")).is_none() && crate::lock_release::lock_banner(None).is_none()
    );
}

#[test]
fn a_lock_is_matched_by_its_path_and_mine_by_the_user_id_never_the_handle() {
    let held = |path: &str, owner_id: &str| Lock {
        repository: String::new(),
        repository_name: String::new(),
        branch: "main".to_string(),
        stale: false,
        path: path.to_string(),
        owner_id: owner_id.to_string(),
        owner_handle: "aiko.tanaka".to_string(),
        locked_at: None,
    };
    let frost = "Content/Frost.umap";
    assert_eq!(
        pages::lock_view(Some(&[held("Content/Copy.umap", USER)]), frost, Some(USER), NOW).state,
        "free"
    );
    assert_eq!(
        pages::lock_view(Some(&[held(frost, USER)]), frost, Some(USER), NOW).state,
        "mine"
    );
    // An owner equal to the session's handle is another user's lock.
    assert_eq!(
        pages::lock_view(Some(&[held(frost, "aiko.tanaka")]), frost, Some(USER), NOW).state,
        "other"
    );
    assert_eq!(
        pages::lock_view(Some(&[held(frost, USER)]), frost, None, NOW).state,
        "other"
    );
}
