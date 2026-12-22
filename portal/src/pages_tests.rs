//! Render tests of the browse pages over fake data: the data is on the page and what a user
//! typed is escaped.

use lore_wire::lore::thin_client::v1::NodeType;

use super::fixtures::*;
use super::*;
use crate::lore::linked::Link;
use crate::pages;
use crate::request_id::RequestTag;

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
            &pages::empty(
                user(),
                view(&listed),
                "lore.emberline.gg",
                crate::about::About::head(&listed),
            ),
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
