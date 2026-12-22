//! `Revisions::touched_patterns` against a fake loreserver that streams diffs as v0.16.0 does.

use super::bridge_config::{bridge_vars, config_of};
use super::fake_diff::{change, header, message, End, FakeDiff, Pair};
use super::fake_lore::FakeLore;
use super::lore_client::grpc_timeout;
use super::token_cache::{token, Mint};
use super::*;
use crate::bridge::{Bridge, BridgeConfig};
use crate::client::LoreClient;
use crate::revisions::LorehubRevisions;
use crate::token::TokenCache;
use crate::touched::{self, DIFF_DEADLINE};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{
    Action, DiffChange, DiffConflict, DiffPartition, NodeType, RevisionDiffResponse,
};
use lorehubapi::{PatternTouch, Revisions, TouchedPatterns, MAX_PATH_PATTERNS, MAX_PATH_PATTERN_BYTES};
use std::time::Instant;
use Action::{Add, Delete, Keep, Move};
use NodeType::{Directory, File, Link};

const REPO: RepositoryId = [7; 16];
const TARGET: [u8; 32] = [0xaa; 32];
const SOURCE: [u8; 32] = [0xbb; 32];
const BASE: [u8; 32] = [0xcc; 32];
const MAIN: u8 = 1;
const TOPIC: u8 = 2;

fn pair(from: [u8; 32], to: [u8; 32]) -> Pair {
    (from.to_vec(), to.to_vec())
}

fn changes(changes: Vec<DiffChange>) -> Vec<RevisionDiffResponse> {
    changes
        .into_iter()
        .map(|change| message(Payload::Change(change)))
        .collect()
}

/// A stream of `header` and `rest` that ends as it should.
fn diff(header: RevisionDiffResponse, rest: Vec<RevisionDiffResponse>) -> FakeDiff {
    FakeDiff {
        messages: std::iter::once(header).chain(rest).collect(),
        ..Default::default()
    }
}

/// The 2-way diff from `from` to the source head, on a branch of its own.
fn two_way(from: [u8; 32], rest: Vec<RevisionDiffResponse>) -> (Pair, FakeDiff) {
    (
        pair(from, SOURCE),
        diff(header((MAIN, 3, &from), (TOPIC, 5, &SOURCE), None), rest),
    )
}

/// The header of the 3-way diff of two heads that both moved since `base`, then `rest`.
fn three_way(base: &[u8], rest: Vec<RevisionDiffResponse>) -> (Pair, FakeDiff) {
    let header = header((MAIN, 4, &TARGET), (TOPIC, 5, &SOURCE), Some(base));
    (pair(TARGET, SOURCE), diff(header, rest))
}

async fn serve(diffs: impl IntoIterator<Item = (Pair, FakeDiff)>) -> (FakeLore, BridgeConfig) {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().diffs = diffs.into_iter().collect();
    let addr = fake.serve(None).await;
    (
        fake,
        config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap(),
    )
}

fn owned(patterns: &[&str]) -> Vec<String> {
    patterns.iter().map(|pattern| pattern.to_string()).collect()
}

async fn ask(config: BridgeConfig, patterns: &[&str]) -> Result<TouchedPatterns, Error> {
    let revisions = LorehubRevisions::default();
    let bridge = Bridge::new(config, Mint::answering(vec![token("t1")]));
    revisions.wire(Some(Arc::new(bridge))).unwrap();
    revisions
        .touched_patterns(to_hex(&REPO), to_hex(&TARGET), to_hex(&SOURCE), owned(patterns))
        .await
}

/// The same with `within` in place of the 45 s.
async fn ask_within(config: BridgeConfig, patterns: &[String], within: Duration) -> Result<Vec<PatternTouch>, Error> {
    let tokens = TokenCache::new(Mint::answering(vec![token("t1")]), &config);
    let lore = LoreClient::new(&config, Arc::new(tokens)).unwrap();
    let until = tokio::time::Instant::now() + within;
    let compiled = touched::compile(patterns).unwrap();
    let asked = (&compiled, patterns.len());
    touched::touched(&lore, &REPO, (&TARGET, &SOURCE), asked, until).await
}

/// The count and example of each pattern, for a diff the target head has no part in.
async fn touches(rest: Vec<RevisionDiffResponse>, patterns: &[&str]) -> Vec<(u32, Option<String>)> {
    let (_fake, config) = serve([two_way(TARGET, rest)]).await;
    found(ask(config, patterns).await.unwrap())
}

fn found(answer: TouchedPatterns) -> Vec<(u32, Option<String>)> {
    answer
        .patterns
        .into_iter()
        .map(|touch| (touch.count, touch.example))
        .collect()
}

fn hit(count: u32, example: &str) -> (u32, Option<String>) {
    (count, Some(example.into()))
}

const NONE: (u32, Option<String>) = (0, None);

#[tokio::test]
async fn without_a_merge_base_the_first_diff_answers_each_pattern_in_order() {
    let rest = changes(vec![
        change(Keep, Directory, "Content"),
        change(Keep, File, "Content/Maps/a.umap"),
        change(Add, File, "Content/Maps/b.umap"),
        change(Delete, File, "Docs/read.md"),
    ]);
    let (fake, config) = serve([two_way(TARGET, rest)]).await;
    let answer = ask(config, &["Source/", "content/maps/", "Docs/*", "Content"])
        .await
        .unwrap();
    assert_eq!(
        found(answer),
        [NONE, hit(2, "Content/Maps/a.umap"), hit(1, "Docs/read.md"), NONE],
        "a folder kept in place is no change of its own"
    );
    assert_eq!(fake.state.lock().unwrap().diffed, [pair(TARGET, SOURCE)]);
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].partition.as_deref(), Some(&REPO[..]));
    assert_eq!(seen[0].bearer.as_deref(), Some("Bearer t1"));
    let timeout = grpc_timeout(seen[0].timeout.as_deref().expect("a grpc-timeout"));
    assert!(
        timeout > DIFF_DEADLINE - Duration::from_secs(5) && timeout <= DIFF_DEADLINE,
        "{timeout:?}"
    );
}

#[tokio::test]
async fn a_merge_base_is_where_the_sources_changes_are_read_from() {
    // The 3-way stream names what the target touched too, leaves out what only the source did, and
    // never ends: only its header may be read.
    let (key, mut both) = three_way(&BASE, changes(vec![change(Keep, File, "Docs/read.md")]));
    both.end = End::Stall;
    let own = two_way(BASE, changes(vec![change(Keep, File, "Content/a.umap")]));
    let (fake, config) = serve([(key, both), own]).await;
    let asked = ask(config, &["Docs/", "Content/"]);
    let answer = tokio::time::timeout(Duration::from_secs(8), asked)
        .await
        .expect("the 3-way stream was read on");
    assert_eq!(found(answer.unwrap()), [NONE, hit(1, "Content/a.umap")]);
    assert_eq!(
        fake.state.lock().unwrap().diffed,
        [pair(TARGET, SOURCE), pair(BASE, SOURCE)]
    );
}

#[tokio::test]
async fn a_second_merge_base_or_one_that_is_no_revision_is_an_error() {
    let second = diff(header((MAIN, 1, &BASE), (TOPIC, 5, &SOURCE), Some(&TARGET)), vec![]);
    let (_fake, config) = serve([three_way(&BASE, vec![]), (pair(BASE, SOURCE), second)]).await;
    let e = ask(config, &["Content/"]).await.unwrap_err();
    assert_eq!(e.status, Status::Internal, "{e:?}");

    for base in [&b""[..], b"short"] {
        let (_fake, config) = serve([three_way(base, vec![])]).await;
        let e = ask(config, &["Content/"]).await.unwrap_err();
        assert_eq!(e.status, Status::Internal, "{base:?}: {e:?}");
    }
}

/// A rewritten target leaves both heads on one branch, the source numbered no higher than the target.
#[tokio::test]
async fn revision_numbers_do_not_decide_which_diff_answers() {
    for number in [2, 4] {
        let header = header((MAIN, 4, &TARGET), (MAIN, number, &SOURCE), None);
        let own = diff(header, changes(vec![change(Keep, File, "Content/a.umap")]));
        let (fake, config) = serve([(pair(TARGET, SOURCE), own)]).await;
        let answer = ask(config, &["Content/"]).await.unwrap();
        assert_eq!(found(answer), [hit(1, "Content/a.umap")], "source number {number}");
        assert_eq!(fake.state.lock().unwrap().diffed, [pair(TARGET, SOURCE)]);
    }
}

#[tokio::test]
async fn equal_heads_touch_nothing() {
    assert_eq!(touches(vec![], &["**", "Content/"]).await, [NONE, NONE]);
}

#[tokio::test]
async fn both_paths_of_a_moved_file_count() {
    let split = changes(vec![
        change(Delete, File, "Old/a.umap"),
        change(Add, File, "New/a.umap"),
    ]);
    let both = [hit(1, "Old/a.umap"), hit(1, "New/a.umap"), hit(2, "Old/a.umap")];
    assert_eq!(touches(split, &["Old/", "New/", "**/*.umap"]).await, both);

    let moved = DiffChange {
        path_from: "Old/a.umap".into(),
        ..change(Move, File, "New/a.umap")
    };
    assert_eq!(
        touches(changes(vec![moved]), &["Old/", "New/", "**/*.umap"]).await,
        [hit(1, "Old/a.umap"), hit(1, "New/a.umap"), hit(1, "New/a.umap")],
        "one change counts once for a pattern both its paths match"
    );
}

#[tokio::test]
async fn a_renamed_or_deleted_folder_touches_what_it_could_hold() {
    let patterns = [
        "Content/Maps/",
        "**/*.umap",
        "Content/Maps/deep/x",
        "Docs/",
        "*.umap",
        "Content/*",
    ];
    // As loreserver sends a folder renamed only in case: one entry, its files not listed, and a node
    // type that is the protobuf default.
    let renamed = DiffChange {
        path: "Content/maps".into(),
        path_from: "Content/Maps".into(),
        action: Move as i32,
        ..Default::default()
    };
    let deleted = change(Delete, Directory, "Content/maps");
    for folder in [renamed, deleted] {
        let below = hit(1, "Content/maps/");
        assert_eq!(
            touches(changes(vec![folder.clone()]), &patterns).await,
            [below.clone(), below.clone(), below, NONE, NONE, hit(1, "Content/maps")],
            "{folder:?}"
        );
    }
    let elsewhere = DiffChange {
        path_from: "Docs".into(),
        ..change(Move, Directory, "Texts")
    };
    assert_eq!(
        touches(changes(vec![elsewhere]), &["Docs/", "Texts/"]).await,
        [hit(1, "Docs/"), hit(1, "Texts/")]
    );

    let added = changes(vec![
        change(Add, Directory, "Content/Maps"),
        change(Add, File, "Content/Maps/notes.txt"),
    ]);
    assert_eq!(
        touches(added, &["**/*.umap", "Content/Maps/", "Content/*"]).await,
        [NONE, hit(1, "Content/Maps/notes.txt"), hit(1, "Content/Maps")],
        "the files of an added folder are listed"
    );
}

#[tokio::test]
async fn a_changed_link_touches_what_could_match_below_its_mount() {
    let patterns = [
        "Content/Shared/",
        "**/*.umap",
        "Content/*",
        "Content/Shared",
        "Content/Other/",
        "Docs/",
    ];
    let below = hit(1, "Content/Shared/");
    let mount = hit(1, "Content/Shared");
    let expected = [below.clone(), below, mount.clone(), mount, NONE, NONE];
    let link = |action| DiffChange {
        link_repository_index: 1,
        ..change(action, Link, "Content/Shared")
    };
    for action in [Add, Keep, Delete] {
        assert_eq!(
            touches(changes(vec![link(action)]), &patterns).await,
            expected,
            "{action:?}"
        );
    }
    let twice = changes(vec![link(Keep), link(Keep)]);
    assert_eq!(
        touches(twice, &patterns).await,
        expected,
        "a re-pin sent twice is one change"
    );

    let moved = DiffChange {
        path_from: "Docs/Shared".into(),
        ..link(Move)
    };
    assert_eq!(
        touches(changes(vec![moved]), &["Content/Shared/", "Docs/Shared/", "Texts/"]).await,
        [hit(1, "Content/Shared/"), hit(1, "Docs/Shared/"), NONE]
    );
}

#[tokio::test]
async fn nothing_below_a_mount_counts_by_itself() {
    let linked = |change: DiffChange, index| DiffChange {
        link_repository_index: index,
        ..change
    };
    let announce = |index: u32| {
        message(Payload::Partition(DiffPartition {
            index,
            link_partition: vec![index as u8; 16].into(),
        }))
    };
    let mut rest = vec![announce(1), announce(2)];
    rest.extend(changes(vec![
        linked(change(Keep, Link, "Plugins/Shared"), 1),
        linked(change(Keep, File, "Plugins/Shared/a.umap"), 1),
        linked(change(Delete, Directory, "Plugins/Shared/Maps"), 1),
        linked(change(Add, Link, "Plugins/Shared/Nested"), 2),
        linked(change(Add, File, "Plugins/Shared/Nested/b.umap"), 2),
        linked(change(Delete, Link, "Plugins/Gone"), 1),
        linked(change(Delete, Link, "Plugins/Gone/Nested"), 2),
        change(Keep, File, "Plugins/SharedOwn/c.txt"),
    ]));
    let patterns = ["Plugins/*", "**/*.umap", "Plugins/Shared/*", "Plugins/SharedOwn/"];
    let mounts = 2;
    assert_eq!(
        touches(rest, &patterns).await,
        [
            hit(mounts, "Plugins/Shared"),
            hit(mounts, "Plugins/Shared/"),
            hit(1, "Plugins/Shared/"),
            hit(1, "Plugins/SharedOwn/c.txt")
        ]
    );
}

#[tokio::test]
async fn a_diff_not_read_to_its_end_is_an_error() {
    let one = || changes(vec![change(Keep, File, "Content/a.umap")]);
    let ending = |end| {
        let (key, diff) = two_way(TARGET, one());
        (key, FakeDiff { end, ..diff })
    };
    let conflict = message(Payload::Conflict(DiffConflict {
        change_from: Some(change(Keep, File, "Content/a.umap")),
        change_to: Some(change(Keep, File, "Content/a.umap")),
    }));
    let bare = |messages| {
        let diff = FakeDiff {
            messages,
            ..Default::default()
        };
        (pair(TARGET, SOURCE), diff)
    };
    let cases = [
        ("broken", ending(End::Status(Code::Unavailable)), Status::Unavailable),
        (
            "over its size",
            ending(End::Status(Code::ResourceExhausted)),
            Status::Unavailable,
        ),
        ("cut without a status", ending(End::Cut), Status::Unavailable),
        (
            "not found on the way",
            ending(End::Status(Code::NotFound)),
            Status::Internal,
        ),
        ("empty", bare(vec![]), Status::Internal),
        ("without its header", bare(one()), Status::Internal),
        (
            "an unknown message",
            two_way(TARGET, vec![RevisionDiffResponse { payload: None }]),
            Status::Internal,
        ),
        (
            "a conflict without a base",
            two_way(TARGET, vec![conflict]),
            Status::Internal,
        ),
    ];
    for (what, diff, status) in cases {
        let (_fake, config) = serve([diff]).await;
        let e = ask(config, &["Content/"]).await.expect_err(what);
        assert_eq!(e.status, status, "{what}: {e:?}");
    }

    // The diff from the merge base breaks after the 3-way header was fine.
    let (key, own) = two_way(BASE, one());
    let own = FakeDiff {
        end: End::Status(Code::Unavailable),
        ..own
    };
    let (_fake, config) = serve([three_way(&BASE, vec![]), (key, own)]).await;
    let e = ask(config, &["Content/"]).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
}

#[tokio::test]
async fn a_change_lorehub_cannot_read_is_an_error() {
    let own = change(Keep, File, "Docs/a.txt");
    let linked = |change: DiffChange| DiffChange {
        link_repository_index: 1,
        ..change
    };
    let node_type = DiffChange {
        node_type: 3,
        ..own.clone()
    };
    let action = DiffChange { action: 5, ..own };
    let cases = [
        ("an unknown node type", node_type.clone()),
        ("one in a linked repository", linked(node_type)),
        ("an unknown action", action.clone()),
        ("one in a linked repository", linked(action)),
        ("a file moved from nowhere", change(Move, File, "Docs/a.txt")),
        ("a folder moved from nowhere", change(Move, Directory, "Docs")),
        ("a link moved from nowhere", linked(change(Move, Link, "Docs/Shared"))),
    ];
    for (what, change) in cases {
        let (_fake, config) = serve([two_way(TARGET, changes(vec![change.clone()]))]).await;
        let e = ask(config, &["Content/"]).await.expect_err(what);
        assert_eq!(e.status, Status::Internal, "{what}: {change:?}: {e:?}");
    }
    let foreign = linked(change(Move, File, "Plugins/Shared/a.umap"));
    assert_eq!(
        touches(changes(vec![foreign]), &["**"]).await,
        [NONE],
        "not a move of this repository"
    );
}

/// NotFound is a lorehub without the method, so a head loreserver does not know must not be one.
#[tokio::test]
async fn an_unknown_head_is_not_not_found() {
    let (_fake, config) = serve([]).await;
    let e = ask(config, &["Content/"]).await.unwrap_err();
    assert_eq!(e.status, Status::Internal, "{e:?}");
}

#[tokio::test]
async fn one_deadline_covers_both_diffs() {
    let within = Duration::from_millis(1500);
    let (key, both) = three_way(&BASE, vec![]);
    let both = FakeDiff {
        wait: Duration::from_millis(1000),
        ..both
    };
    let (base, own) = two_way(BASE, vec![]);
    let own = FakeDiff { end: End::Stall, ..own };
    let (fake, config) = serve([(key, both), (base, own)]).await;
    let started = Instant::now();
    let e = ask_within(config, &owned(&["Content/"]), within).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    let took = started.elapsed();
    assert!(took >= within && took < Duration::from_millis(2400), "{took:?}");
    let second = grpc_timeout(fake.seen()[1].timeout.as_deref().unwrap());
    assert!(
        second <= Duration::from_millis(500),
        "the second diff has what is left: {second:?}"
    );
}

#[tokio::test]
async fn a_read_longer_than_the_other_calls_deadline_is_answered() {
    let (key, own) = two_way(TARGET, changes(vec![change(Keep, File, "Content/a.umap")]));
    let own = FakeDiff {
        wait: crate::reconcile::READ_DEADLINE + Duration::from_millis(500),
        ..own
    };
    let (_fake, config) = serve([(key, own)]).await;
    assert_eq!(
        found(ask(config, &["Content/"]).await.unwrap()),
        [hit(1, "Content/a.umap")]
    );
}

/// Every message is there at once, so only the matching takes time.
#[tokio::test]
async fn the_deadline_holds_while_folders_are_matched() {
    let folder = "a/".repeat(119) + "a";
    let folders = (0..20_000)
        .map(|n| change(Delete, Directory, &format!("{folder}{n}")))
        .collect();
    let (_fake, config) = serve([two_way(TARGET, changes(folders))]).await;
    let patterns = vec!["*/".repeat(MAX_PATH_PATTERN_BYTES / 2); MAX_PATH_PATTERNS];
    let started = Instant::now();
    let e = ask_within(config, &patterns, Duration::from_millis(500))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[tokio::test]
async fn what_is_no_question_never_reaches_loreserver() {
    let (fake, config) = serve([two_way(TARGET, vec![])]).await;
    let long = "a".repeat(MAX_PATH_PATTERN_BYTES + 1);
    let many = vec!["a"; MAX_PATH_PATTERNS + 1];
    for patterns in [
        &[][..],
        &many,
        &[""],
        &[long.as_str()],
        &["a", "/a"],
        &["a/../b"],
        &["ok", "["],
    ] {
        let e = ask(config.clone(), patterns).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{patterns:?}: {e:?}");
    }
    let revisions = LorehubRevisions::default();
    revisions
        .wire(Some(Arc::new(Bridge::new(config, Mint::answering(vec![])))))
        .unwrap();
    let (zero, head) = (to_hex(&[0; 32]), to_hex(&SOURCE));
    for (target, source) in [(&zero, &head), (&head, &zero)] {
        let asked = revisions.touched_patterns(to_hex(&REPO), target.clone(), source.clone(), owned(&["a"]));
        assert_eq!(asked.await.unwrap_err().status, Status::Invalid);
    }
    assert!(fake.seen().is_empty());
}
