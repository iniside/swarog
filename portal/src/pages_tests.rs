//! Render tests of the browse pages over fake data: the data is on the page and what a user
//! typed is escaped.

use lore_wire::lore::model::v1::{Address, Branch};
use lore_wire::lore::thin_client::v1::{NodeType, Revision, TreeNode, TreeRevision};
use tonic::codegen::Bytes;

use super::*;
use crate::gateway::Lock;
use crate::lore::linked::Link;
use crate::lore::RepositoryId;
use crate::pages;
use crate::request_id::RequestTag;
use crate::views::Views;

/// The fixtures' authors, each named by `lorehub.users` as its id.
static AUTHORS: std::sync::LazyLock<Names> = std::sync::LazyLock::new(|| Names::answered(&[("diego.r", "diego.r")]));

const NOW: u64 = 1_800_000_000_000;
/// The signed-in user's id.
const USER: &str = "user-7";

fn views() -> Views {
    Views::new(Some("emberline-prod")).unwrap()
}

/// The page with minijinja's `&#x2f;` (its escape of a slash) read back as the slash it means.
fn render(name: &str, model: &impl serde::Serialize) -> String {
    views().render(name, model).unwrap().replace("&#x2f;", "/")
}

fn user() -> Option<User> {
    Some(User::new("aiko.tanaka", "csrf-token"))
}

fn id(n: u8) -> RepositoryId {
    RepositoryId([n; 16])
}

fn repo(n: u8, name: &str, description: &str) -> ListedRepository {
    ListedRepository {
        id: id(n),
        name: name.to_string(),
        description: description.to_string(),
        default_branch: "main".to_string(),
        public: false,
        actions: Vec::new(),
        last_push_at: None,
        last_push_handle: None,
        locks: None,
    }
}

fn branches(count: usize, cut: bool) -> Listing<Branch> {
    Listing {
        entries: vec![Branch::default(); count],
        cut,
    }
}

fn view(repo: &ListedRepository) -> RepoView {
    RepoView::new(repo, &branches(23, false), "lore.emberline.gg")
}

fn node(path: &str, kind: NodeType, size: u64, revision: u32) -> TreeEntry {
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

fn revision(index: u32, number: u64, author: &str, message: &str, age_ms: u64) -> TreeRevision {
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

fn tree(entries: Vec<TreeEntry>, cut: bool) -> Tree {
    Tree {
        listing: Listing { entries, cut },
        revisions: vec![
            revision(1, 42, "diego.r", "Frostreach: north gate <blockout>", 6 * 60_000),
            revision(2, 40, "jonas.l", "Describe layout", 4 * 86_400_000),
        ],
    }
}

fn folder_input<'a>(
    tree: &'a Tree,
    folder: &'a str,
    known: &'a [ListedRepository],
    readme: Option<&'a str>,
) -> FolderInput<'a> {
    let readme_node = crate::pages::readme_node(tree);
    FolderInput {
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

#[test]
fn the_repositories_page_lists_names_escapes_text_and_says_when_cut() {
    let listing = Listing {
        entries: vec![
            repo(1, "ashfall-game", "maps <script>alert(1)"),
            repo(2, "ashfall-art", "art"),
        ],
        cut: true,
    };
    let page = render(
        "repositories.html",
        &pages::repositories(user(), &listing, false, "", &Default::default(), NOW),
    );
    assert!(
        page.contains(&format!(
            r#"<a class="repo-name" href="/r/{}">ashfall-game</a>"#,
            id(1).hex()
        )),
        "{page}"
    );
    assert!(
        page.contains("ashfall-art") && page.contains("2 repositories you can access in emberline-prod"),
        "{page}"
    );
    assert!(
        page.contains("maps &lt;script&gt;alert(1)") && !page.contains("<script>alert"),
        "{page}"
    );
    assert!(page.contains("cut at 1,000"), "{page}");
    let empty = Listing::<ListedRepository>::default();
    let page = render(
        "repositories.html",
        &pages::repositories(user(), &empty, false, "", &Default::default(), NOW),
    );
    assert!(page.contains("No repositories") && !page.contains("cut at"), "{page}");
}

/// A listed repository last pushed `age_ms` before [`NOW`] by `handle`, with `locks`.
fn pushed(n: u8, name: &str, age_ms: Option<u64>, handle: &str, locks: Option<u32>) -> ListedRepository {
    let mut r = repo(n, name, &format!("{name} description"));
    r.last_push_at = age_ms.map(|age| iso(NOW - age));
    r.last_push_handle = Some(handle.to_string());
    r.locks = locks;
    r
}

/// `ms` as lorehub writes it: RFC3339 in UTC with microseconds.
fn iso(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Civil date from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}000Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60,
        ms % 1000
    )
}

#[test]
fn rfc3339_times_parse_to_unix_milliseconds() {
    assert_eq!(pages::rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        pages::rfc3339_ms("2026-12-10T08:00:00.123456Z"),
        Some(1_796_889_600_123)
    );
    assert_eq!(pages::rfc3339_ms("2000-02-29T12:30:05.5Z"), Some(951_827_405_500));
    assert_eq!(pages::rfc3339_ms(&iso(NOW + 789)), Some(NOW + 789));
    for bad in [
        "",
        "2026-12-10",
        "2026-12-10T08:00:00+00:00",
        "2026-13-10T08:00:00Z",
        "2026-12-10T08:00:00.Z",
        "x026-12-10T08:00:00Z",
    ] {
        assert_eq!(pages::rfc3339_ms(bad), None, "{bad}");
    }
}

#[test]
fn the_repositories_list_shows_last_push_and_locks_and_sorts_by_last_push() {
    let listing = Listing {
        entries: vec![
            pushed(1, "zeta-never", None, "nobody", None),
            pushed(2, "beta-old", Some(2 * 86_400_000), "priya.n", Some(1)),
            pushed(3, "alpha-never", None, "nobody", Some(0)),
            pushed(4, "gamma-new", Some(6 * 60_000), "diego.r", Some(14)),
        ],
        cut: false,
    };
    for visibility in [false, true] {
        let page = render(
            "repositories.html",
            &pages::repositories(user(), &listing, visibility, "", &Default::default(), NOW),
        );
        assert!(
            page.contains(r#"<th>Last push</th>"#) && page.contains(r#"<th style="text-align: right">Locks</th>"#),
            "{page}"
        );
        assert!(
            page.contains(
                r#"<th style="text-align: right">Open merge requests</th><th style="text-align: right">Locks</th>"#
            ),
            "{page}"
        );
        assert!(
            page.contains(r#"<td>6 min ago <span class="dim">· diego.r</span></td>"#),
            "{page}"
        );
        assert!(
            page.contains(r#"<td>2 d ago <span class="dim">· priya.n</span></td>"#),
            "{page}"
        );
        // No push: a dash and no handle; no lock count: a dash; zero locks: 0.
        assert!(
            page.contains(r#"<td><span class="dim">—</span></td>"#) && !page.contains("nobody"),
            "{page}"
        );
        assert!(page.contains(r#"<td style="text-align: right">14</td>"#), "{page}");
        assert!(page.contains(r#"<td style="text-align: right">0</td>"#), "{page}");
        assert!(
            page.contains(r#"<td style="text-align: right"><span class="dim">—</span></td>"#),
            "{page}"
        );
        assert!(
            page.contains("Sorted by last push") && page.contains(r#"name="q""#),
            "{page}"
        );
        let at = |name: &str| page.find(&format!(">{name}</a>")).unwrap();
        // Newest push first, no push last, then by name.
        assert!(at("gamma-new") < at("beta-old"), "{page}");
        assert!(at("beta-old") < at("alpha-never"), "{page}");
        assert!(at("alpha-never") < at("zeta-never"), "{page}");
    }
}

#[test]
fn the_repositories_filter_keeps_name_or_description_matches_and_the_toolbar() {
    let mut art = repo(2, "ashfall-art", "Source ART scenes");
    art.last_push_at = Some(iso(NOW - 1000));
    let listing = Listing {
        entries: vec![repo(1, "ashfall-game", "maps"), art, repo(3, "tools", "pipeline")],
        cut: false,
    };
    let page = render(
        "repositories.html",
        &pages::repositories(user(), &listing, false, "  Art ", &Default::default(), NOW),
    );
    assert!(
        page.contains(">ashfall-art</a>") && !page.contains(">ashfall-game</a>") && !page.contains(">tools</a>"),
        "{page}"
    );
    assert!(
        page.contains(r#"value="Art""#) && page.contains("3 repositories you can access"),
        "{page}"
    );
    let page = render(
        "repositories.html",
        &pages::repositories(user(), &listing, false, "PIPE", &Default::default(), NOW),
    );
    assert!(
        page.contains(">tools</a>") && !page.contains(">ashfall-art</a>"),
        "description match: {page}"
    );
    let page = render(
        "repositories.html",
        &pages::repositories(None, &listing, true, "<b>nothing", &Default::default(), NOW),
    );
    assert!(
        page.contains("No repositories match") && page.contains("Filter by name or description"),
        "{page}"
    );
    assert!(
        page.contains("&lt;b&gt;nothing") && !page.contains("<b>nothing"),
        "{page}"
    );
    assert!(!page.contains("<table"), "{page}");
}

#[test]
fn the_root_page_shows_rows_a_cut_note_the_readme_and_both_link_forms() {
    let known = [repo(1, "ashfall-game", "game"), repo(9, "engine-fork", "engine")];
    let entries = vec![
        node("README.md", NodeType::File, 2662, 2),
        node("Content", NodeType::Directory, 58_911 * 1024, 1),
        node("<i>x.txt", NodeType::File, 400, 0),
        TreeEntry::Link(Link {
            path: "Engine".into(),
            repository: Some(id(9)),
            tracking: true,
        }),
        TreeEntry::Link(Link {
            path: "Vendor/third<party>".into(),
            repository: None,
            tracking: false,
        }),
    ];
    let tree = tree(entries, true);
    let mut input = folder_input(&tree, "", &known, Some("# Title\n\n<script>x</script>\n"));
    input.repo.device = "https://id.example/accounts/oidc/device".to_string();
    let page = render("repo-files.html", &pages::files(input));
    let repo_href = format!("/r/{}", id(1).hex());
    assert!(
        page.contains(&format!(r#"<a class="nm" href="{repo_href}/tree/Content">Content</a>"#)),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"href="{repo_href}/blob/README.md""#)),
        "{page}"
    );
    assert!(
        page.contains("rev:42") && page.contains("diego.r") && page.contains("6 min ago"),
        "{page}"
    );
    assert!(page.contains("Frostreach: north gate &lt;blockout&gt;"), "{page}");
    assert!(
        page.contains("rev:40") && page.contains("4 d ago") && page.contains("2.6 KB"),
        "{page}"
    );
    assert!(page.contains("&lt;i&gt;x.txt") && !page.contains("<i>x"), "{page}");
    // A link with a repository links to its page and names it; one without says where it is from.
    assert!(
        page.contains(&format!(r#"<a class="nm" href="/r/{}">Engine</a>"#, id(9).hex())),
        "{page}"
    );
    assert!(
        page.contains("Link to <span class=\"mono\">engine-fork</span>"),
        "{page}"
    );
    assert!(page.contains(r#"<span class="nm">third&lt;party&gt;</span>"#), "{page}");
    assert!(page.contains("Linked from another repository"), "{page}");
    assert!(page.contains("1 folder, 2 files, 2 links"), "{page}");
    assert!(page.contains("cut at 1,000"), "{page}");
    assert!(
        page.contains("<h1>Title</h1>") && page.contains("&lt;script&gt;x&lt;/script&gt;"),
        "{page}"
    );
    assert!(!page.contains("No README in this folder"), "{page}");
    assert!(
        page.contains("lore clone lore://lore.emberline.gg/ashfall-game"),
        "{page}"
    );
    // The Clone panel copies its command and links the issuer's device approval page.
    let copy = r#"<button class="btn sm" type="button" data-copy="lore clone lore://lore.emberline.gg/ashfall-game">Copy</button>"#;
    assert!(page.contains(copy), "{page}");
    assert!(
        page.contains(
            r#"<a href="https://id.example/accounts/oidc/device" style="color: var(--accent)">Connect a device</a>"#
        ),
        "{page}"
    );
    // Folders come before files, links with the folders.
    let at = |needle: &str| page.find(needle).unwrap();
    assert!(
        at(">Content<") < at("README.md</a>") && at(">Engine<") < at("README.md</a>"),
        "{page}"
    );
}

#[test]
fn a_link_row_has_no_last_change_cells_and_a_folder_has_an_up_row_and_crumbs() {
    let known = [repo(1, "ashfall-game", "game")];
    let tree = tree(
        vec![
            node("Content/Maps", NodeType::Directory, 10, 1),
            TreeEntry::Link(Link {
                path: "Content/Link".into(),
                repository: Some(id(1)),
                tracking: false,
            }),
        ],
        false,
    );
    let model = pages::files(folder_input(&tree, "Content", &known, None));
    let page = render("repo-folder.html", &model);
    let repo_href = format!("/r/{}", id(1).hex());
    assert!(
        page.contains(&format!(r#"<a class="nm" href="{repo_href}">..</a>"#)),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"href="{repo_href}/tree/Content/Maps""#)),
        "{page}"
    );
    assert!(
        page.contains("<b>Content</b>") && page.contains("History of this folder"),
        "{page}"
    );
    assert!(
        page.contains("No README in this folder") && !page.contains("cut at"),
        "{page}"
    );
    assert!(
        page.contains(r#"<span class="sz"></span><span class="when"></span>"#),
        "{page}"
    );
    // No device approval page known: the Clone panel has no "Connect a device" link.
    assert!(!page.contains("Connect a device"), "{page}");
}

#[test]
fn a_folders_top_crumbs_link_the_branch_and_each_parent_segment_and_end_on_the_folder() {
    let known = [repo(1, "ashfall-game", "game")];
    let tree = tree(
        vec![node("Content/Maps/Frostreach/a.umap", NodeType::File, 10, 1)],
        false,
    );
    let page = render(
        "repo-folder.html",
        &pages::files(folder_input(&tree, "Content/Maps/Frostreach", &known, None)),
    );
    let repo_href = format!("/r/{}", id(1).hex());
    let crumbs = format!(
        concat!(
            r#"<a class="mono" href="{0}">ashfall-game</a><span class="sep">/</span><a class="mono" href="{0}">main</a>"#,
            r#"<span class="sep">/</span><a class="mono" href="{0}/tree/Content">Content</a>"#,
            r#"<span class="sep">/</span><a class="mono" href="{0}/tree/Content/Maps">Maps</a>"#,
            r#"<span class="sep">/</span><span class="cur mono">Frostreach</span></nav>"#,
        ),
        repo_href
    );
    assert!(page.contains(&crumbs), "{page}");
    // The folder crumbs replace the branch-only tail.
    assert!(!page.contains(r#"<span class="cur mono">main</span>"#), "{page}");
}

#[test]
fn a_folders_readme_links_resolve_against_that_folder() {
    let known = [repo(1, "ashfall-game", "game")];
    let tree = tree(vec![node("Content/README.md", NodeType::File, 10, 1)], false);
    let model = pages::files(folder_input(&tree, "Content", &known, Some("[m](Maps/a.md) [up](../)")));
    let page = render("repo-folder.html", &model);
    let repo_href = format!("/r/{}", id(1).hex());
    assert!(
        page.contains(&format!(r#"<a href="{repo_href}/blob/Content/Maps/a.md">m</a>"#)),
        "{page}"
    );
    assert!(page.contains(&format!(r#"<a href="{repo_href}">up</a>"#)), "{page}");
}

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
    let model = pages::file_text(input, "int x = 1 < 2;\n\nreturn;\n", None);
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
        &pages::file_text(input, "one\ntwo\nthree\n", Some(vec![false, true, false])),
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
    let page = render("file-text.html", &pages::file_text(input, "one\n", Some(vec![false])));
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
        let model = pages::file_asset(input, "binary, not diffable as text", lock, true);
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
            &pages::file_asset(file_input(&tree, node, "hero.psd", &known), "binary", Some(lock), true),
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

#[test]
fn a_cut_folder_without_its_readme_in_the_first_entries_claims_no_readme() {
    let known = [repo(1, "ashfall-game", "game")];
    for (cut, claimed) in [(true, false), (false, true)] {
        let tree = tree(vec![node("a.txt", NodeType::File, 1, 1)], cut);
        let page = render("repo-files.html", &pages::files(folder_input(&tree, "", &known, None)));
        assert_eq!(page.contains("No README in this folder"), claimed, "cut {cut}: {page}");
        assert_eq!(
            page.contains("too large to check for a README"),
            cut,
            "cut {cut}: {page}"
        );
    }
}

#[test]
fn the_state_pages_say_what_failed_and_the_shell_has_the_account_menu() {
    for (kind, heading, retry) in [
        (StateKind::NotFound, "Not found", false),
        (StateKind::Unavailable, "Lore is not answering", true),
        (StateKind::Failed, "Could not load this page", true),
        (StateKind::PastCut, "This folder is too large to search", false),
    ] {
        let tag = RequestTag {
            id: "0123456789ab".to_string(),
            retry: Some("/r/x?branch=main".to_string()),
            partial: Default::default(),
        };
        let page = render("state.html", &pages::state(user(), kind).failed_with(503, Some(tag)));
        assert!(page.contains(heading), "{page}");
        let form = r#"<form method="get" action="/r/x"><input type="hidden" name="branch" value="main"><button class="btn sm" type="submit">Retry</button></form>"#;
        assert_eq!(page.contains(form), retry, "{page}");
        assert_eq!(page.matches(">Retry<").count(), usize::from(retry), "{page}");
    }
    let page = render("state.html", &pages::state(user(), StateKind::NotFound));
    assert!(
        page.contains(r#"aria-label="Account menu""#) && page.contains("Signed in as"),
        "{page}"
    );
    assert!(
        page.contains(r#"<form method="post" action="/logout">"#) && page.contains("csrf-token"),
        "{page}"
    );
    assert_eq!(
        page.matches("action=\"/logout\"").count(),
        1,
        "sign-out only in the account menu: {page}"
    );
}

#[test]
fn the_empty_repository_page_has_the_tabs_and_the_quick_start_from_login_to_push() {
    for (actions, settings) in [(vec![], false), (vec!["read".to_string(), "admin".to_string()], true)] {
        let mut listed = repo(1, "ashfall-game", "game");
        listed.actions = actions;
        let page = render(
            "repo-empty.html",
            &pages::empty(user(), view(&listed), "lore.emberline.gg"),
        );
        assert!(
            page.contains("This repository is empty")
                && page.contains(r#"<a class="btn sm" href="/repositories">Repositories</a>"#)
        );
        assert!(
            page.contains(r#"<a class="tab on" href="/r/01010101010101010101010101010101">Files</a>"#),
            "{page}"
        );
        assert!(page.contains(">History</a>"), "{page}");
        assert_eq!(
            page.contains(r#"href="/r/01010101010101010101010101010101/settings">Settings</a>"#),
            settings,
            "{page}"
        );
        let commands = [
            "lore login lore://lore.emberline.gg",
            "lore clone lore://lore.emberline.gg/ashfall-game",
            "cd ./ashfall-game",
            "lore stage --scan .",
            r#"lore commit "First commit""#,
            "lore push",
        ];
        let mut at = 0;
        for command in commands {
            let found = page[at..].find(&format!(r#"<span class="mono">{command}</span>"#));
            at += found.unwrap_or_else(|| panic!("{command} after the one before it: {page}"));
        }
    }
}

#[test]
fn the_anonymous_repositories_page_has_the_sign_in_button_and_the_visibility_badges() {
    let mut private = repo(2, "ashfall-art", "art");
    private.public = false;
    let mut public = repo(1, "ashfall-game", "game");
    public.public = true;
    let listing = Listing {
        entries: vec![public, private],
        cut: false,
    };
    let page = render(
        "repositories.html",
        &pages::repositories(None, &listing, true, "", &Default::default(), NOW),
    );
    assert!(
        page.contains(r#"<a class="btn primary" href="/login">Sign in</a>"#),
        "{page}"
    );
    assert!(page.contains("2 public repositories in emberline-prod"), "{page}");
    assert!(
        page.contains("<th>Visibility</th>") && page.contains(r#"<span class="badge info">Public</span>"#),
        "{page}"
    );
    assert!(page.contains(r#"<span class="badge plain">Private</span>"#), "{page}");
    assert!(
        page.contains("Private repositories are not listed. Sign in to see the ones you have access to."),
        "{page}"
    );
    assert!(!page.contains("Signed in as") && !page.contains("/logout"), "{page}");
    // Signed in, the footer is the mockup's; with no anonymous client there is no column.
    let page = render(
        "repositories.html",
        &pages::repositories(user(), &listing, true, "", &Default::default(), NOW),
    );
    assert!(
        page.contains("Private repositories you have no access to are not listed."),
        "{page}"
    );
    assert!(!page.contains(r#"href="/login">Sign in"#), "{page}");
    let page = render(
        "repositories.html",
        &pages::repositories(user(), &listing, false, "", &Default::default(), NOW),
    );
    assert!(!page.contains("Visibility") && !page.contains("badge"), "{page}");
}

#[test]
fn an_anonymous_repository_page_says_public_and_no_access_and_not_found_offers_sign_in() {
    let mut listed = repo(1, "ashfall-game", "game");
    listed.public = true;
    let tree = tree(vec![node("Content", NodeType::Directory, 10, 1)], false);
    let mut input = folder_input(&tree, "", std::slice::from_ref(&listed), None);
    input.user = None;
    input.repo = view(&listed);
    let page = render("repo-files.html", &pages::files(input));
    assert!(page.contains(r#"<span class="badge info">Public</span>"#), "{page}");
    assert!(page.contains("<dt>Your access</dt><dd>none — sign in</dd>"), "{page}");
    assert!(
        page.contains(r#"<a class="btn primary" href="/login">Sign in</a>"#),
        "{page}"
    );
    let page = render("state.html", &pages::state(None, StateKind::NotFound));
    assert!(
        page.contains("Not found — sign in to see private repositories"),
        "{page}"
    );
    assert!(page.contains("There is no public repository with this name."), "{page}");
    assert!(
        page.contains(r#"<a class="btn sm primary" href="/login">Sign in</a>"#) && !page.contains(">Retry<"),
        "{page}"
    );
    // The mockup's "not found, signed out" cell: a "Repository" panel head and a lock icon.
    assert!(
        page.contains(r#"<div class="panel-head"><div class="panel-title">Repository</div></div>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<rect x="5" y="11" width="14" height="10" rx="2"></rect>"#),
        "{page}"
    );
    let page = render("state.html", &pages::state(user(), StateKind::NotFound));
    // The one lock rect is the My locks nav icon.
    assert!(
        !page.contains("panel-head") && page.matches(r#"<rect x="5" y="11""#).count() == 1,
        "signed in, no lock head: {page}"
    );
}

#[test]
fn sizes_times_and_paths_read_as_the_mockup_shows_them() {
    assert_eq!(size(0), "0 B");
    assert_eq!(size(410), "410 B");
    assert_eq!(size(1536), "1.5 KB");
    assert_eq!(size(412 * 1024 * 1024), "412 MB");
    assert_eq!(ago(NOW, NOW), "just now");
    assert_eq!(ago(NOW - 3 * 3_600_000, NOW), "3 h ago");
    assert_eq!(ago(NOW - 2 * 31_536_000_000, NOW), "2 y ago");
    assert_eq!(encode_path("a b/ü.txt"), "a%20b/%C3%BC.txt");
}

/// `known`'s first repository with `actions` and `locks`, its root page (`user` signed in or not) over `entries`.
fn root_page(actions: &[&str], locks: Option<u32>, signed_in: bool, entries: Vec<TreeEntry>, cut: bool) -> String {
    let mut listed = repo(1, "ashfall-game", "game");
    listed.actions = actions.iter().map(|a| a.to_string()).collect();
    listed.locks = locks;
    let known = [listed];
    let tree = tree(entries, cut);
    let mut input = folder_input(&tree, "", &known, None);
    if !signed_in {
        input.user = None;
    }
    render("repo-files.html", &pages::files(input))
}

#[test]
fn the_header_badge_and_your_access_name_the_highest_action_and_the_chip_shows_only_without_write() {
    let cases: [(&[&str], &str, &str, bool); 6] = [
        (&[], "read", "plain", true),
        (&["read", "presign"], "read", "plain", true),
        (&["read", "write"], "write", "accent", false),
        (&["read", "admin"], "admin", "ok", true),
        (&["read", "write", "admin"], "admin", "ok", false),
        (&["read", "write", "admin", "owner"], "owner", "ok", false),
    ];
    for (actions, label, tone, read_only) in cases {
        let page = root_page(actions, None, true, vec![node("a.txt", NodeType::File, 1, 0)], false);
        let badge = format!(r#"<span class="badge {tone}">{label}</span>"#);
        let h1 = format!(r#"<span class="mono">ashfall-game</span>{badge}"#);
        assert!(page.contains(&h1), "{actions:?}: {page}");
        assert!(
            page.contains(&format!("<dt>Your access</dt><dd>{badge}</dd>")),
            "{actions:?}: {page}"
        );
        assert_eq!(
            page.contains(r#"<span class="ro-chip">Read only</span>"#),
            read_only,
            "{actions:?}: {page}"
        );
    }
    // Signed out: no badge, no chip, and About asks to sign in.
    let page = root_page(&[], None, false, vec![node("a.txt", NodeType::File, 1, 0)], false);
    assert!(
        page.contains(r#"<span class="mono">ashfall-game</span></h1>"#),
        "{page}"
    );
    assert!(
        !page.contains("ro-chip") && page.contains("<dt>Your access</dt><dd>none — sign in</dd>"),
        "{page}"
    );
}

#[test]
fn the_locks_tab_counts_the_locks_lore_last_saw_and_without_the_bridge_draws_no_count() {
    let entries = || vec![node("a.txt", NodeType::File, 1, 0)];
    let page = root_page(&["read"], Some(14), true, entries(), false);
    assert!(
        page.contains(r#"/locks">Locks <span class="count">14</span></a>"#),
        "{page}"
    );
    let page = root_page(&["read"], None, true, entries(), false);
    assert!(page.contains(r#"/locks">Locks</a>"#), "{page}");
}

#[test]
fn about_sums_the_root_levels_sizes_on_the_pages_branch_and_hides_it_when_cut_or_below_the_root() {
    let entries = || {
        vec![
            node("README.md", NodeType::File, 2048, 0),
            node("Content", NodeType::Directory, 3 * 1024 * 1024, 0),
            TreeEntry::Link(Link {
                path: "Engine".into(),
                repository: Some(id(9)),
                tracking: true,
            }),
        ]
    };
    let page = root_page(&["read"], None, true, entries(), false);
    assert!(page.contains("<dt>Size on main</dt><dd>3.0 MB</dd>"), "{page}");
    let page = root_page(&["read"], None, true, entries(), true);
    assert!(!page.contains("Size on"), "a cut root level: {page}");
    // On another branch the label names it.
    let known = [repo(1, "ashfall-game", "game")];
    let tree = tree(entries(), false);
    let mut input = folder_input(&tree, "", &known, None);
    input.repo.branch = "feature/x".to_string();
    let page = render("repo-files.html", &pages::files(input));
    assert!(page.contains("<dt>Size on feature/x</dt><dd>3.0 MB</dd>"), "{page}");
    // A folder page reads its own level, not the root's.
    let page = render(
        "repo-folder.html",
        &pages::files(folder_input(&tree, "Content", &known, None)),
    );
    assert!(!page.contains("Size on"), "{page}");
}
