//! Render tests of the history, revision and branch pages over fake data: the data is on the page,
//! what a user typed is escaped, a cut diff and both link forms say so.

use lore_wire::lore::model::v1::{Address, Branch, RevisionIdentifier};
use lore_wire::lore::thin_client::v1::revision::Parent;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, Revision};
use lore_wire::urc::model::Revision as ListedRevision;
use std::time::{Duration, Instant};

use tonic::codegen::Bytes;

use super::*;
use crate::lore::history::{Count, Divergence, LinkChange};
use crate::lore::{Listing, RepositoryId};
use crate::pages_history;
use crate::views::Views;

/// The fixtures' authors, each named by `lorehub.users` as its id.
static AUTHORS: std::sync::LazyLock<Names> =
    std::sync::LazyLock::new(|| Names::answered(&[("diego.r", "diego.r"), ("marta.k", "marta.k"), ("aiko", "aiko")]));

const NOW: u64 = 1_795_000_000_000;

fn render(name: &str, model: &impl serde::Serialize) -> String {
    Views::new(Some("emberline-prod"))
        .unwrap()
        .render(name, model)
        .unwrap()
        .replace("&#x2f;", "/")
}

fn user() -> Option<User> {
    Some(User::new("aiko.tanaka", "csrf-token"))
}

fn id(n: u8) -> RepositoryId {
    RepositoryId([n; 16])
}

fn repo(n: u8, name: &str) -> ListedRepository {
    ListedRepository {
        id: id(n),
        name: name.to_string(),
        description: Some("game".to_string()),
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

fn view() -> RepoView {
    let branches = Listing {
        entries: vec![Branch::default(); 3],
        cut: false,
    };
    RepoView::new(&repo(1, "ashfall-game"), &branches, "lore.emberline.gg")
}

fn href() -> String {
    format!("/r/{}", id(1).hex())
}

fn listed(sig: u8, number: u64, author: &str, message: &str, at: u64) -> ListedRevision {
    ListedRevision {
        id: Bytes::from(vec![sig; 4]),
        commit_message: message.to_string(),
        timestamp: at,
        created_by: author.to_string(),
        number,
        parent_self: Some(Bytes::from(vec![sig - 1; 4])),
        ..Default::default()
    }
}

#[test]
fn hex_round_trips_and_refuses_what_is_not_hex() {
    assert_eq!(hex(&[0, 0xab, 0x7f]), "00ab7f");
    assert_eq!(unhex("00ab7F"), Some(vec![0, 0xab, 0x7f]));
    for bad in ["", "abc", "zz", "é1", &"ab".repeat(65)] {
        assert_eq!(unhex(bad), None, "{bad}");
    }
}

#[test]
fn days_are_named_in_utc() {
    // 2026-11-23 13:58 UTC.
    let at = 1_795_442_280_000;
    assert_eq!(date(at), "23 Nov 2026");
    assert_eq!(clock(at), "13:58");
    assert_eq!(day_label(at, at + 3_600_000), "Today · 23 Nov 2026");
    assert_eq!(day_label(at, at + 86_400_000), "Yesterday · 23 Nov 2026");
    assert_eq!(day_label(at, at + 3 * 86_400_000), "23 Nov 2026");
    assert_eq!(day_and_time(at, at + 3_600_000), "today at 13:58");
    assert_eq!(day_and_time(at, at + 86_400_000), "yesterday at 13:58");
    assert_eq!(day_and_time(at, at + 3 * 86_400_000), "on 23 Nov 2026 at 13:58");
}

#[test]
fn the_history_page_groups_by_day_marks_head_and_merge_and_escapes() {
    let mut merge = listed(9, 41, "marta.k", "Merge of the <b>feature</b>", NOW - 3_600_000);
    merge.parent_other = Some(Bytes::from_static(b"other"));
    let revisions = vec![
        listed(10, 42, "diego.r", "Frostreach: fix <script>x</script>", NOW - 60_000),
        merge,
        listed(8, 40, "jonas.l", "Old work", NOW - 5 * 86_400_000),
    ];
    let page = history(HistoryInput {
        user: user(),
        repo: view(),
        revisions: &revisions,
        more: true,
        from: None,
        trail: &[],
        path: Some("Content/<Maps>"),
        names: &AUTHORS,
        merges: &HashMap::new(),
        now_ms: NOW,
    });
    let page = render("history.html", &page);
    let rev = format!("{}/rev/{}", href(), "0a0a0a0a");
    assert!(
        page.contains(&format!(
            r#"<a href="{rev}" style="color: var(--text); font-weight: 500">"#
        )),
        "{page}"
    );
    assert!(
        page.contains("rev:42") && page.contains("rev:41") && page.contains("rev:40"),
        "{page}"
    );
    let copy = |id: &str| {
        format!(
            r#"<button class="btn sm ghost" type="button" aria-label="Copy revision id" data-copy="{id}">Copy</button>"#
        )
    };
    for full in ["0a0a0a0a", "09090909", "08080808"] {
        assert!(
            page.contains(&copy(full)),
            "the full revision id {full} is copied: {page}"
        );
    }
    assert!(
        page.contains("Today ·") && page.contains("diego.r") && page.contains("head of main"),
        "{page}"
    );
    assert_eq!(page.matches("head of main").count(), 1, "{page}");
    assert!(
        page.contains("· merge") && page.contains("Merge of the &lt;b&gt;feature&lt;/b&gt;"),
        "{page}"
    );
    assert!(
        page.contains("fix &lt;script&gt;x&lt;/script&gt;") && !page.contains("<script>x"),
        "{page}"
    );
    assert!(
        page.contains("Content/&lt;Maps&gt;") && page.contains("cannot be filtered by path"),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"href="{}/history?older=07070707""#, href())),
        "{page}"
    );
    assert!(page.contains("Showing 3 revisions; older revisions follow"), "{page}");
    assert!(
        page.contains(r#"class="tab on" href="/r/"#) && page.contains(">History</a>"),
        "{page}"
    );
    let empty = history(HistoryInput {
        user: user(),
        repo: view(),
        revisions: &[],
        more: false,
        from: Some("0b0b0b0b"),
        trail: &[],
        path: None,
        names: &Names::default(),
        merges: &HashMap::new(),
        now_ms: NOW,
    });
    let page = render("history.html", &empty);
    assert!(
        page.contains("No revisions.") && page.contains(&format!(r#"href="{}/history">Newer"#, href())),
        "{page}"
    );
    assert!(
        page.contains(r#"<button class="btn sm" type="button" disabled>Older</button>"#),
        "{page}"
    );
}

#[test]
fn newer_goes_back_one_page_through_the_trail_and_older_carries_the_trail_on() {
    let revisions = vec![listed(8, 40, "jonas.l", "Old work", NOW - 60_000)];
    let trail = ["0c0c".to_string(), "0d0d".to_string()];
    let page = history(HistoryInput {
        user: user(),
        repo: view(),
        revisions: &revisions,
        more: true,
        from: Some("0e0e"),
        trail: &trail,
        path: None,
        names: &Names::default(),
        merges: &HashMap::new(),
        now_ms: NOW,
    });
    let page = render("history.html", &page);
    let link = |label: &str, query: &str| format!(r#"<a class="btn sm" href="{}/history?{query}">{label}</a>"#, href());
    assert!(
        page.contains(&link("Newer", "older=0d0d&amp;trail=0c0c")),
        "the trail's last page: {page}"
    );
    assert!(
        page.contains(&link("Older", "older=07070707&amp;trail=0c0c%2C0d0d%2C0e0e")),
        "{page}"
    );
    assert!(
        !page.contains("head of main"),
        "a later page does not start at the head: {page}"
    );
    let first = history(HistoryInput {
        user: user(),
        repo: view(),
        revisions: &revisions,
        more: true,
        from: None,
        trail: &[],
        path: None,
        names: &Names::default(),
        merges: &HashMap::new(),
        now_ms: NOW,
    });
    let page = render("history.html", &first);
    assert!(
        page.contains(r#"<button class="btn sm" type="button" disabled>Newer</button>"#),
        "{page}"
    );
    assert!(
        page.contains(&link("Older", "older=07070707")),
        "the first page starts no trail: {page}"
    );
}

#[test]
fn the_pager_links_keep_the_branch_after_the_trail() {
    let revisions = vec![listed(8, 40, "jonas.l", "Old work", NOW - 60_000)];
    let trail = ["0c0c".to_string(), "0d0d".to_string()];
    let mut repo = view();
    repo.on = format!("?branch={}", crate::merge_request_pages::query_value("feat/a&b"));
    assert_eq!(repo.on, "?branch=feat%2Fa%26b");
    let page = history(HistoryInput {
        user: user(),
        repo,
        revisions: &revisions,
        more: true,
        from: Some("0e0e"),
        trail: &trail,
        path: None,
        names: &Names::default(),
        merges: &HashMap::new(),
        now_ms: NOW,
    });
    let page = render("history.html", &page);
    let link = |label: &str, query: &str| format!(r#"<a class="btn sm" href="{}/history?{query}">{label}</a>"#, href());
    assert!(
        page.contains(&link("Newer", "older=0d0d&amp;trail=0c0c&amp;branch=feat%2Fa%26b")),
        "{page}"
    );
    assert!(
        page.contains(&link(
            "Older",
            "older=07070707&amp;trail=0c0c%2C0d0d%2C0e0e&amp;branch=feat%2Fa%26b"
        )),
        "{page}"
    );
}

#[test]
fn the_trail_keeps_only_its_last_cursors_and_newer_then_reaches_the_first_page() {
    use crate::cursor_trail::{trail_of, trail_text, MAX_TRAIL};
    let cursor = |n: usize| format!("{n:04x}");
    let full: Vec<String> = (0..MAX_TRAIL).map(cursor).collect();
    let revisions = vec![listed(8, 40, "jonas.l", "Old work", NOW - 60_000)];
    let page = history(HistoryInput {
        user: user(),
        repo: view(),
        revisions: &revisions,
        more: true,
        from: Some("ffff"),
        trail: &full,
        path: None,
        names: &Names::default(),
        merges: &HashMap::new(),
        now_ms: NOW,
    });
    let page = render("history.html", &page);
    let link = |label: &str, query: &str| format!(r#"<a class="btn sm" href="{}/history?{query}">{label}</a>"#, href());
    // Older carries the trail plus this page's cursor: one past the cap, so the oldest cursor is dropped.
    let carried: Vec<String> = (1..MAX_TRAIL).map(cursor).chain(["ffff".to_string()]).collect();
    assert!(
        page.contains(&link(
            "Older",
            &format!("older=07070707&amp;trail={}", carried.join("%2C"))
        )),
        "{page}"
    );
    // Newer still goes back one page.
    let before: Vec<String> = (0..MAX_TRAIL - 1).map(cursor).collect();
    assert!(
        page.contains(&link(
            "Newer",
            &format!("older={}&amp;trail={}", cursor(MAX_TRAIL - 1), before.join("%2C"))
        )),
        "{page}"
    );
    // A typed trail longer than the cap is read as its last cursors.
    let long: Vec<String> = (0..MAX_TRAIL + 10).map(cursor).collect();
    assert_eq!(trail_of(&long.join(",")), long[10..].to_vec());
    assert_eq!(trail_of(&trail_text(&long)), long[10..].to_vec());
    // A trail walked back to its end: Newer goes to the first page, not further back.
    let page = history(HistoryInput {
        user: user(),
        repo: view(),
        revisions: &revisions,
        more: true,
        from: Some("0000"),
        trail: &[],
        path: None,
        names: &Names::default(),
        merges: &HashMap::new(),
        now_ms: NOW,
    });
    let page = render("history.html", &page);
    assert!(page.contains(&format!(r#"href="{}/history">Newer"#, href())), "{page}");
}

fn change(path: &str, action: Action, from: bool, to: bool) -> DiffChange {
    let address = |n: u8| {
        Some(Address {
            hash: Bytes::from(vec![n; 2]),
            context: Bytes::new(),
        })
    };
    DiffChange {
        path: path.to_string(),
        action: action as i32,
        node_type: NodeType::File as i32,
        content_from: from.then(|| address(0xa1)).flatten(),
        content_to: to.then(|| address(0xb2)).flatten(),
        ..Default::default()
    }
}

fn text(s: &str) -> Read {
    Read::Content(Content::Bytes(s.as_bytes().to_vec()))
}

fn revision_input<'a>(
    revision: &'a Revision,
    diff: Option<&'a Diff>,
    reads: Vec<(Read, Read)>,
    known: &'a [ListedRepository],
) -> RevisionInput<'a> {
    let deadline = Instant::now() + Duration::from_secs(3600);
    RevisionInput {
        user: user(),
        repo: view(),
        revision,
        diff,
        reads,
        late: false,
        deadline,
        known,
        names: &AUTHORS,
        merge_request: None,
        now_ms: NOW,
    }
}

#[test]
fn the_binary_totals_from_the_sizes_alone_are_the_line_diffs_totals_and_none_with_a_side_unread() {
    let changes = [
        change("A.umap", Action::Keep, true, true),
        change("B.ini", Action::Keep, true, true),
        change("C.uasset", Action::Add, false, true),
    ];
    let changes: Vec<&DiffChange> = changes.iter().collect();
    let blob = |len: usize| Read::Content(Content::Bytes(vec![0xff; len]));
    let reads = || {
        vec![
            (blob(2_000), blob(5_000)),
            (text("a\n"), text("b\n")),
            (Read::None, blob(300)),
        ]
    };
    let deadline = Instant::now() + Duration::from_secs(3600);
    let expected = Binary {
        files: 2,
        added: 3_300,
        removed: 0,
    };
    assert_eq!(binary(&changes, &reads()), Some(expected));
    assert_eq!(diffs(&changes, &reads(), deadline).binary, Some(expected));
    let mut unread = reads();
    unread[0].1 = Read::Failed;
    assert_eq!(binary(&changes, &unread), None, "an unread side");
    assert_eq!(binary(&changes, &reads()[..2]), None, "a change not read");
    assert!(binary_view(Some(Binary::default())).is_none(), "no asset file, no view");
    let view = binary_view(Some(expected)).unwrap();
    assert_eq!((view.added, view.removed), (size(3_300), size(0)));
}

fn the_revision() -> Revision {
    Revision {
        signature: Bytes::from_static(&[0x9b, 0x31]),
        commit_message: "Hub <Ashgate>: vendor stalls\n\nAdds <i>six</i> stalls.".to_string(),
        created_by: "marta.k".to_string(),
        timestamp: NOW - 86_400_000,
        number: 38,
        parent_self: Some(Parent {
            signature: Bytes::from_static(&[0xd3]),
            identifier: Some(RevisionIdentifier {
                branch_id: Bytes::new(),
                number: 37,
            }),
        }),
        parent_other: Some(Parent {
            signature: Bytes::from_static(&[0x4c, 0x7a]),
            identifier: None,
        }),
        ..Default::default()
    }
}

#[test]
fn the_revision_page_shows_a_line_diff_sizes_links_and_a_cut_note() {
    let known = [repo(1, "ashfall-game"), repo(9, "engine-fork")];
    let link = |path: &str, repository: Option<RepositoryId>, action| LinkChange {
        link: Link {
            path: path.to_string(),
            repository,
            tracking: false,
        },
        action,
    };
    let diff = Diff {
        changes: vec![
            change("Source/<Vendor>.cpp", Action::Keep, true, true),
            change("Content/Hub.umap", Action::Keep, true, true),
            change("Content/New.uasset", Action::Add, false, true),
            change("Config/Old.ini", Action::Delete, true, false),
            change("Content/Shrunk.uasset", Action::Keep, true, true),
        ],
        conflicts: Vec::new(),
        links: vec![
            link("Engine", Some(id(9)), Action::Keep),
            link("Vendor/third<party>", None, Action::Add),
        ],
        cut: true,
        hidden_conflicts: 0,
        other_paths: Vec::new(),
        ..Default::default()
    };
    let reads = vec![
        (text("a\nb\nc\nd\ne\nf\ng\nh\n"), text("a\nb\nc\nd\nE <x>\nf\ng\nh\n")),
        (
            Read::Content(Content::Bytes(vec![0, 1, 2])),
            Read::Content(Content::TooLarge { size: 4 * 1024 * 1024 }),
        ),
        (Read::None, Read::Content(Content::CannotPreview { size: 2048 })),
        (Read::Failed, Read::None),
        (
            Read::Content(Content::CannotPreview { size: 3072 }),
            Read::Content(Content::CannotPreview { size: 1024 }),
        ),
    ];
    let revision = the_revision();
    let page = render(
        "revision.html",
        &pages_history::revision(revision_input(&revision, Some(&diff), reads, &known)),
    );
    assert!(page.contains("<h1>Hub &lt;Ashgate&gt;: vendor stalls</h1>"), "{page}");
    assert!(page.contains("Adds &lt;i&gt;six&lt;/i&gt; stalls."), "{page}");
    assert!(
        page.contains("rev:38") && page.contains("marta.k") && page.contains("committed yesterday at 11:06"),
        "{page}"
    );
    assert!(
        !page.contains("UTC") && !page.contains(" ago"),
        "the commit time is a day and a clock time: {page}"
    );
    assert!(
        page.contains(r#"<button class="btn" type="button" data-copy="9b31">Copy id</button>"#),
        "{page}"
    );
    assert!(
        page.contains(".fl-row:target { background: var(--selected); }"),
        "{page}"
    );
    assert!(
        page.contains(r#"<div class="fl-row" id="file-1">"#)
            && page.contains(r##"<a href="#file-1" style="color: inherit">Source/&lt;Vendor&gt;.cpp</a>"##),
        "{page}"
    );
    assert!(
        page.contains(r#"<div class="fl-row" id="file-5">"#) && !page.contains(r#"id="file-6""#),
        "one marker target per changed file: {page}"
    );
    assert!(page.contains("<span>merge</span>"), "{page}");
    assert!(
        page.contains(&format!(r#"href="{}/rev/d3">rev:37</a>"#, href())),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"href="{}/rev/4c7a">rev:4c7a"#, href())),
        "{page}"
    );
    assert!(page.contains("@@ -2,7 +2,7 @@"), "{page}");
    assert!(
        page.contains(r#"<tr class="del">"#) && page.contains(r#"<tr class="add">"#),
        "{page}"
    );
    assert!(
        page.contains("E &lt;x&gt;") && page.contains("Source/&lt;Vendor&gt;.cpp"),
        "{page}"
    );
    assert!(
        page.contains("+1") && page.contains("−1") && page.contains("5 files"),
        "{page}"
    );
    assert!(
        page.contains("4.0 MB") && page.contains("3 B") && page.contains("2.0 KB"),
        "{page}"
    );
    assert!(
        page.contains("+4.0 MB"),
        "a modified binary shows how much it grew: {page}"
    );
    assert!(
        page.contains("−2.0 KB"),
        "a modified binary shows how much it shrank: {page}"
    );
    assert!(
        page.contains("compares sizes, not contents") && page.contains("could not be read"),
        "{page}"
    );
    assert!(page.contains("cut at 1,000"), "{page}");
    assert!(
        page.contains(&format!(r#"<a href="/r/{}">Engine</a>"#, id(9).hex())),
        "{page}"
    );
    assert!(
        page.contains(r#"link to <span class="mono">engine-fork</span>"#),
        "{page}"
    );
    assert!(
        page.contains("third&lt;party&gt;") && page.contains("linked from another repository"),
        "{page}"
    );
    assert!(page.contains("2 links"), "{page}");
}

#[test]
fn the_revision_page_lists_files_past_the_diff_cap_and_a_first_revision_has_no_diff() {
    let changes = (0..MAX_DIFFS + 2)
        .map(|n| change(&format!("f{n}.txt"), Action::Add, false, true))
        .collect();
    let diff = Diff {
        changes,
        ..Default::default()
    };
    let reads = (0..MAX_DIFFS).map(|_| (Read::None, text("x\n"))).collect();
    let revision = the_revision();
    let page = render(
        "revision.html",
        &pages_history::revision(revision_input(&revision, Some(&diff), reads, &[])),
    );
    assert!(
        page.contains("f21.txt") && page.contains("the other 2 are only listed"),
        "{page}"
    );
    assert!(!page.contains("cut at 1,000"), "{page}");
    let first = Revision {
        parent_self: None,
        parent_other: None,
        ..the_revision()
    };
    let page = render(
        "revision.html",
        &pages_history::revision(revision_input(&first, None, Vec::new(), &[])),
    );
    assert!(
        page.contains("nothing to compare it with") && page.contains("No files changed."),
        "{page}"
    );
}

/// `n` numbered lines.
fn lines(prefix: &str, n: usize) -> String {
    (0..n).map(|i| format!("{prefix}{i}\n")).collect()
}

#[test]
fn a_diff_past_a_row_cap_is_too_large_and_one_past_the_deadline_took_too_long() {
    let revision = the_revision();
    let file = |n: usize| change(&format!("f{n}.txt"), Action::Keep, true, true);
    let deleted = |page: &str| page.matches(r#"<tr class="del">"#).count();

    // One file shows MAX_FILE_ROWS rows; one more row is too large.
    let diff = Diff {
        changes: vec![file(0), file(1)],
        ..Default::default()
    };
    let reads = vec![
        (text(&lines("a", MAX_FILE_ROWS)), text("")),
        (text(&lines("b", MAX_FILE_ROWS + 1)), text("")),
    ];
    let page = render(
        "revision.html",
        &pages_history::revision(revision_input(&revision, Some(&diff), reads, &[])),
    );
    assert_eq!(deleted(&page), MAX_FILE_ROWS);
    let note = format!("too large to show. Lines before: {}, after: 0.", MAX_FILE_ROWS + 1);
    assert!(page.contains(&note), "{note}");

    // The files of one page show MAX_PAGE_ROWS rows together; the next file is too large.
    assert_eq!(MAX_PAGE_ROWS % MAX_FILE_ROWS, 0);
    let count = MAX_PAGE_ROWS / MAX_FILE_ROWS + 1;
    let diff = Diff {
        changes: (0..count).map(file).collect(),
        ..Default::default()
    };
    let reads = (0..count)
        .map(|_| (text(&lines("c", MAX_FILE_ROWS)), text("")))
        .collect();
    let page = render(
        "revision.html",
        &pages_history::revision(revision_input(&revision, Some(&diff), reads, &[])),
    );
    assert_eq!(deleted(&page), MAX_PAGE_ROWS);
    assert_eq!(page.matches("too large to show").count(), 1);

    // A diff begun at or past the deadline took too long, however small; it is not called too large.
    let diff = Diff {
        changes: vec![file(0)],
        ..Default::default()
    };
    let mut input = revision_input(&revision, Some(&diff), vec![(text("a\n"), text("b\n"))], &[]);
    input.deadline = Instant::now();
    let page = render("revision.html", &pages_history::revision(input));
    assert_eq!(deleted(&page), 0);
    assert!(
        page.contains("This diff took too long to compute. Lines before: 1, after: 1."),
        "{page}"
    );
    assert!(!page.contains("too large to show"), "{page}");
}

/// The branches page of `inputs` against `main`, every author "unknown user" (no names read), at `NOW`.
fn branches_of(user: Option<User>, main: &Branch, inputs: &[BranchInput<'_>], cut: bool, late: bool) -> BranchesPage {
    branches_with(user, main, inputs, cut, late, None)
}

/// [`branches_of`] with the open merge requests `merge_requests`, every branch of `inputs` kept and on one page.
fn branches_with(
    user: Option<User>,
    main: &Branch,
    inputs: &[BranchInput<'_>],
    cut: bool,
    late: bool,
    merge_requests: Option<&OpenSources>,
) -> BranchesPage {
    let names = Names::default();
    let counts = BranchCounts {
        all: inputs.len(),
        ..BranchCounts::default()
    };
    pages_history::branches(BranchesInput {
        user,
        repo: view(),
        default: main,
        inputs,
        query: "",
        show: Show::All,
        counts,
        total: inputs.len(),
        from: 0,
        unread: 0,
        cut,
        late,
        names: &names,
        merge_requests,
        merged: None,
        may_delete: false,
        confirm: false,
        result: None,
        notice: None,
        now_ms: NOW,
    })
}

#[test]
fn a_page_whose_reads_ran_late_says_loreserver_did_not_answer_in_time() {
    let revision = the_revision();
    let changes = (0..3)
        .map(|n| change(&format!("f{n}.txt"), Action::Add, false, true))
        .collect();
    let diff = Diff {
        changes,
        ..Default::default()
    };
    let mut input = revision_input(&revision, Some(&diff), vec![(Read::None, text("x\n"))], &[]);
    input.late = true;
    let page = render("revision.html", &pages_history::revision(input));
    let banner = "Loreserver did not answer in time: 1 changed file is diffed, the other 2 are only listed.";
    assert!(page.contains(banner), "{page}");
    assert!(!page.contains("Diffs are shown for the first"), "{page}");

    let main = branch(1, "main");
    let inputs = [BranchInput {
        branch: &main,
        head: None,
        divergence: None,
    }];
    let page = render("branches.html", &branches_of(user(), &main, &inputs, false, true));
    let banner = "Loreserver did not answer in time: some branches are shown without their head and movement.";
    assert!(page.contains(banner), "{page}");
    let page = render("branches.html", &branches_of(user(), &main, &inputs, false, false));
    assert!(!page.contains("did not answer in time"), "{page}");
    // An Active or Stale list leaves a branch whose head was not read out, and draws a read one without its movement.
    let names = Names::default();
    for show in [Show::Active, Show::Stale] {
        let model = pages_history::branches(BranchesInput {
            user: user(),
            repo: view(),
            default: &main,
            inputs: &inputs,
            query: "",
            show,
            counts: BranchCounts {
                all: 1,
                aged: true,
                ..BranchCounts::default()
            },
            total: 1,
            from: 0,
            unread: 0,
            cut: false,
            late: true,
            names: &names,
            merge_requests: None,
            merged: None,
            may_delete: false,
            confirm: false,
            result: None,
            notice: None,
            now_ms: NOW,
        });
        let page = render("branches.html", &model);
        let banner = "Loreserver did not answer in time: some branches are left out of this list or shown without their movement.";
        assert!(
            page.contains(banner) && !page.contains("without their head"),
            "{show:?}: {page}"
        );
    }
}

fn branch(n: u8, name: &str) -> Branch {
    Branch {
        id: Bytes::from(vec![n]),
        name: name.to_string(),
        ..Default::default()
    }
}

#[test]
fn the_branches_page_labels_since_fork_and_shows_none_for_an_unforked_branch() {
    let main = branch(1, "main");
    let feature = branch(2, "feature/<fog>");
    let other = branch(3, "spike");
    let head = Revision {
        signature: Bytes::from(vec![5; 4]),
        number: 7,
        created_by: "aiko".to_string(),
        commit_message: "Night <fog> density".to_string(),
        timestamp: NOW - 41 * 60_000,
        ..Default::default()
    };
    let moved = Divergence {
        behind: Count {
            revisions: 3,
            more: false,
        },
        ahead: Count {
            revisions: 100,
            more: true,
        },
    };
    let inputs = [
        BranchInput {
            branch: &main,
            head: Some(&head),
            divergence: None,
        },
        BranchInput {
            branch: &feature,
            head: Some(&head),
            divergence: Some(moved),
        },
        BranchInput {
            branch: &other,
            head: None,
            divergence: None,
        },
    ];
    let model = branches_of(user(), &main, &inputs, true, false);
    let page = render("branches.html", &model);
    assert!(
        page.contains("Behind / ahead of") && page.contains("since fork"),
        "{page}"
    );
    assert!(
        page.contains("feature/&lt;fog&gt;") && page.contains("Night &lt;fog&gt; density"),
        "{page}"
    );
    assert!(
        page.contains("41 min ago") && page.contains("rev:7") && page.contains("aiko"),
        "{page}"
    );
    assert!(
        page.contains(r#"<span class="n">3</span>"#) && page.contains(r#"<span class="n">100+</span>"#),
        "{page}"
    );
    assert!(page.contains("base") && page.contains("default"), "{page}");
    assert_eq!(page.matches(r#"<div class="ab">"#).count(), 1, "{page}");
    assert!(
        page.contains("cut at 1,000") && page.contains("Showing 3 of 3+ branches"),
        "{page}"
    );
    assert!(
        page.contains(r#"class="tab on" href="/r/"#) && page.contains(">Branches"),
        "{page}"
    );
}

#[test]
fn a_non_default_branch_links_its_compare_page_and_a_new_merge_request_and_the_default_row_links_neither() {
    let main = branch(1, "main");
    let feature = branch(2, "feature/fog & rain");
    let inputs = [
        BranchInput {
            branch: &main,
            head: None,
            divergence: None,
        },
        BranchInput {
            branch: &feature,
            head: None,
            divergence: None,
        },
    ];
    let model = branches_of(user(), &main, &inputs, false, false);
    let encoded = crate::merge_request_pages::query_value("feature/fog & rain");
    assert!(!encoded.contains(' ') && !encoded.contains('&'), "{encoded}");
    let compare = format!("{}/compare?base=main&amp;head={encoded}", href());
    let new = format!("{}/mr/new?head={encoded}", href());
    let page = render("branches.html", &model);
    assert!(
        page.contains(&format!(r#"<a class="btn sm" href="{compare}">Compare</a>"#)),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"<a class="btn sm" href="{new}">New merge request</a>"#)),
        "{page}"
    );
    assert_eq!(page.matches(">Compare</a>").count(), 1, "{page}");
    assert_eq!(page.matches(r#"<a class="btn sm" href="/r/"#).count(), 2, "{page}");
}

#[test]
fn the_repository_header_offers_a_new_merge_request_to_a_signed_in_user_only() {
    let main = branch(1, "main");
    let feature = branch(2, "spike");
    let inputs = [
        BranchInput {
            branch: &main,
            head: None,
            divergence: None,
        },
        BranchInput {
            branch: &feature,
            head: None,
            divergence: None,
        },
    ];
    let button = format!(
        r#"<a class="btn primary" href="{}/compare">New merge request</a>"#,
        href()
    );
    let page = render("branches.html", &branches_of(user(), &main, &inputs, false, false));
    assert!(page.contains(&button), "{page}");
    let page = render("branches.html", &branches_of(None, &main, &inputs, false, false));
    assert!(!page.contains("New merge request"), "{page}");
    assert!(page.contains(">Compare</a>"), "{page}");
}

/// The Merge request cell of each row of `page`: the cell before its action cell.
pub(crate) fn merge_cells(page: &str) -> Vec<String> {
    let parts: Vec<&str> = page.split(r#"<td style="text-align: right">"#).collect();
    parts[..parts.len() - 1]
        .iter()
        .map(|part| {
            let part = part.trim_end();
            part[part.rfind("<td>").unwrap()..].to_string()
        })
        .collect()
}

#[test]
fn the_merge_request_column_shows_the_number_and_state_none_only_when_the_read_was_whole_and_is_left_out_unread() {
    let main = branch(1, "main");
    let (feature, spike, other) = (branch(2, "feature"), branch(3, "spike"), branch(4, "other"));
    let inputs = [&main, &feature, &spike, &other].map(|branch| BranchInput {
        branch,
        head: None,
        divergence: None,
    });
    let mut sources = OpenSources {
        complete: true,
        ..OpenSources::default()
    };
    sources.by_branch.insert(
        hex(&feature.id),
        SourceOf {
            id: "mr-a".to_string(),
            number: 42,
            draft: false,
        },
    );
    sources.by_branch.insert(
        hex(&spike.id),
        SourceOf {
            id: "mr-b".to_string(),
            number: 39,
            draft: true,
        },
    );
    // A merge request whose source is the default branch is not drawn on its row.
    sources.by_branch.insert(
        hex(&main.id),
        SourceOf {
            id: "mr-c".to_string(),
            number: 7,
            draft: false,
        },
    );
    let page = render(
        "branches.html",
        &branches_with(user(), &main, &inputs, false, false, Some(&sources)),
    );
    assert!(page.contains("<th>Merge request</th>"), "{page}");
    assert!(
        page.contains(r#"<td><span class="mr-id">!42</span> <span class="badge info">open</span></td>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<td><span class="mr-id">!39</span> <span class="badge plain">draft</span></td>"#),
        "{page}"
    );
    assert!(!page.contains("!7<"), "{page}");
    let (none, dash) = (
        r#"<td><span class="dim">none</span></td>"#,
        r#"<td><span class="dim">—</span></td>"#,
    );
    let cells = merge_cells(&page);
    assert_eq!(
        (cells[0].as_str(), cells[3].as_str()),
        (dash, none),
        "the default row and other: {page}"
    );
    let open = |id: &str| format!(r#"<a class="btn sm ghost" href="{}/mr/{id}">Open</a>"#, href());
    assert!(page.contains(&open("mr-a")) && page.contains(&open("mr-b")), "{page}");
    assert_eq!(
        page.matches("New merge request</a>").count(),
        2,
        "other and the header: {page}"
    );

    sources.complete = false;
    let page = render(
        "branches.html",
        &branches_with(user(), &main, &inputs, false, false, Some(&sources)),
    );
    assert!(
        !page.contains(">none<"),
        "a branch past the read page may have one: {page}"
    );
    assert_eq!(merge_cells(&page)[3], dash, "{page}");

    let page = render(
        "branches.html",
        &branches_with(user(), &main, &inputs, false, false, None),
    );
    assert!(
        !page.contains("Merge request</th>") && !page.contains(r#"class="mr-id""#),
        "{page}"
    );
    assert_eq!(page.matches("<th>").count(), 6, "{page}");
    let page = render(
        "branches.html",
        &branches_with(user(), &main, &[], false, false, Some(&sources)),
    );
    assert!(page.contains(r#"<td colspan="7" class="dim">No branches."#), "{page}");
}

#[test]
fn the_toolbar_keeps_the_filter_and_segment_and_the_pager_links_the_pages_around_this_one() {
    let main = branch(1, "main");
    let inputs = [BranchInput {
        branch: &main,
        head: None,
        divergence: None,
    }];
    let names = Names::default();
    let base = |query, show, counts, total, from, unread, cut| {
        pages_history::branches(BranchesInput {
            user: user(),
            repo: view(),
            default: &main,
            inputs: &inputs,
            query,
            show,
            counts,
            total,
            from,
            unread,
            cut,
            late: false,
            names: &names,
            merge_requests: None,
            merged: None,
            may_delete: false,
            confirm: false,
            result: None,
            notice: None,
            now_ms: NOW,
        })
    };
    let counts = BranchCounts {
        all: 120,
        mine: None,
        active: Some(9),
        stale: None,
        aged: true,
    };
    let page = render(
        "branches.html",
        &base("a&<b>", Show::Active, counts, 120, BRANCH_PAGE, 0, false),
    )
    .replace("&amp;", "&");
    let list = format!("{}/branches", href());
    assert!(
        page.contains(&format!(
            r#"<form class="tbl-toolbar" method="get" action="{list}" role="search">"#
        )),
        "{page}"
    );
    assert!(page.contains(r#"name="q" value="a&&lt;b&gt;""#), "{page}");
    assert!(
        page.contains(r#"<input type="hidden" name="show" value="active">"#),
        "{page}"
    );
    let q = "q=a%26%3Cb%3E";
    let segments = format!(
        r#"<div class="seg"><a href="{list}?{q}">All 120</a><a class="on" href="{list}?{q}&show=active">Active 9</a><a href="{list}?{q}&show=stale">Stale</a></div>"#
    );
    assert!(
        page.contains(&segments),
        "no Mine segment without a caller, Stale without a count: {page}"
    );
    assert!(
        page.contains(&format!(
            r#"<a class="btn sm" href="{list}?{q}&show=active">Previous</a>"#
        )),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"<a class="btn sm" href="{list}?{q}&show=active&from={}">Next</a>"#,
            2 * BRANCH_PAGE
        )),
        "{page}"
    );
    assert!(page.contains("Showing 1 of 120 branches."), "{page}");

    // Past a cut listing a count is a floor; the last page has no Next; a left-out branch is named.
    // A list too long to sort by age offers no Active or Stale segment.
    let counts = BranchCounts {
        all: 1000,
        mine: Some(3),
        active: None,
        stale: None,
        aged: false,
    };
    let page = render("branches.html", &base("", Show::All, counts, 1000, 999, 2, true)).replace("&amp;", "&");
    assert!(
        page.contains(r#"<a class="on" href="/r/"#) && page.contains(">All 1000+</a>") && page.contains(">Mine 3+</a>"),
        "{page}"
    );
    assert!(page.contains("Showing 1 of 1000+ branches."), "{page}");
    assert!(
        !page.contains(">Active") && !page.contains(">Stale") && !page.contains("show=active"),
        "{page}"
    );
    assert!(
        page.contains(r#"<button class="btn sm" type="button" disabled>Next</button>"#),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"href="{list}?from={}">Previous</a>"#, 999 - BRANCH_PAGE)),
        "{page}"
    );
    assert!(
        page.contains("2 branches are left out of this list: their heads were not read."),
        "{page}"
    );
    assert!(!page.contains(r#"name="show""#), "{page}");
}

#[test]
fn a_head_older_than_the_stale_age_is_stale_and_a_newer_one_is_not() {
    let at = |age: u64| Revision {
        timestamp: NOW - age,
        ..Default::default()
    };
    assert!(!stale(&at(STALE_AFTER_MS), NOW));
    assert!(stale(&at(STALE_AFTER_MS + 1), NOW));
    assert!(
        !stale(
            &Revision {
                timestamp: NOW + 5,
                ..Default::default()
            },
            NOW
        ),
        "a head from the future is active"
    );
}

#[test]
fn an_empty_branch_listing_spans_every_column() {
    let main = branch(1, "main");
    let page = render("branches.html", &branches_of(user(), &main, &[], false, false));
    assert!(page.contains(r#"<td colspan="6" class="dim">No branches."#), "{page}");
    assert_eq!(page.matches("<th>").count(), 6, "{page}");
}

#[test]
fn a_file_whose_line_endings_changed_shows_only_its_real_edit_and_says_the_endings_changed() {
    let diff = Diff {
        changes: vec![change("Config/DefaultEngine.ini", Action::Keep, true, true)],
        ..Default::default()
    };
    let reads = vec![(text("[A]\r\nx=1\r\ny=2\r\n"), text("[A]\nx=1\ny=2\nz=3\n"))];
    let revision = the_revision();
    let page = render(
        "revision.html",
        &pages_history::revision(revision_input(&revision, Some(&diff), reads, &[])),
    );
    assert!(page.contains("Line endings changed from CRLF to LF."), "{page}");
    assert!(
        page.contains(r#"<tr class="add">"#) && !page.contains(r#"<tr class="del">"#),
        "only the added line: {page}"
    );
    assert!(page.contains("+1") && !page.contains("−1"), "{page}");

    let reads = vec![(text("a\r\nb\r\n"), text("a\r\nB\r\n"))];
    let page = render(
        "revision.html",
        &pages_history::revision(revision_input(&revision, Some(&diff), reads, &[])),
    );
    assert!(!page.contains("Line endings changed"), "same endings, no note: {page}");
}

#[test]
fn matched_merge_revisions_link_the_merge_request_on_history_and_revision_pages() {
    let mut matched = listed(9, 41, "marta.k", "Merge !38", NOW - 3_600_000);
    matched.parent_other = Some(Bytes::from_static(b"other"));
    let mut unmatched = listed(8, 40, "marta.k", "Unmatched merge", NOW - 7_200_000);
    unmatched.parent_other = Some(Bytes::from_static(b"other"));
    let revisions = vec![matched, unmatched];
    let merges = HashMap::from([(
        "09090909".to_string(),
        MergeRevisionRef {
            revision: "09090909".to_string(),
            merge_request_id: "mr-38".to_string(),
            number: 38,
            target_branch: "main".to_string(),
        },
    )]);
    let page = render(
        "history.html",
        &history(HistoryInput {
            user: user(),
            repo: view(),
            revisions: &revisions,
            more: false,
            from: None,
            trail: &[],
            path: None,
            names: &AUTHORS,
            merges: &merges,
            now_ms: NOW,
        }),
    );
    let mr_link = format!(r#"<a class="mr-id" href="{}/mr/mr-38">!38</a>"#, href());
    assert!(page.contains(&mr_link), "{page}");
    assert_eq!(
        page.matches("· merge").count(),
        1,
        "only the unmatched merge row keeps the fallback: {page}"
    );

    let revision = the_revision();
    let mut input = revision_input(&revision, None, Vec::new(), &[]);
    input.merge_request = Some(MergedRequest {
        id: "mr-38".to_string(),
        number: 38,
        target: "release/<0.9>".to_string(),
    });
    let page = render("revision.html", &pages_history::revision(input));
    assert!(
        page.contains(&format!(
            r#"<span>merge of {mr_link} into <span class="ref">release/&lt;0.9&gt;</span></span>"#
        )),
        "{page}"
    );
    assert!(!page.contains("<span>merge</span>"), "{page}");
}
