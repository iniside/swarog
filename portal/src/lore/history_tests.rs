//! Revisions, diffs and history against the fake loreserver: each call's metadata and
//! request, a diff cut at its cap, ahead and behind counted from the two walks with "100+" when a
//! walk had more, no walk for a branch that did not fork from the default one, and a stalled server
//! timing each call out. The D6 mapping of every call is in
//! `lore::tests`.

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use lore_wire::lore::model::v1::{Branch, BranchPoint};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{
    Action, DiffChange, DiffConflict, DiffPartition, NodeType, Revision, RevisionDiffHeader, RevisionDiffResponse,
};
use lore_wire::urc::model::Revision as ListedRevision;
use tonic::codegen::Bytes;
use url::Url;

use super::{Count, Diff, Divergence, HistoryQuery, LinkChange, RevisionRef, DIFF_CAP, HISTORY_PAGE};
use crate::auth::Timeouts;
use crate::change_summary::not_held;
use crate::lore::fake_lore::{diff_header, FakeLore, Seen};
use crate::lore::linked::Link;
use crate::lore::{Lore, LoreError, RepositoryId};

const REPO: RepositoryId = RepositoryId([5; 16]);
const TOKEN: &str = "repo-token";

fn lore_at(addr: SocketAddr) -> Lore {
    Lore::new(&Url::parse(&format!("http://{addr}")).unwrap(), None, Timeouts::DEFAULT).unwrap()
}

fn seen(method: &'static str) -> Seen {
    Seen {
        method,
        partition: Some(REPO.0.to_vec()),
        bearer: Some(format!("Bearer {TOKEN}")),
        resources: Vec::new(),
    }
}

fn sig(name: &str) -> Bytes {
    Bytes::copy_from_slice(name.as_bytes())
}

fn branch(id: &str, tip: &str, fork: Option<(&str, &str)>) -> Branch {
    Branch {
        id: sig(id),
        name: id.to_string(),
        latest: sig(tip),
        stack: fork
            .map(|(on, at)| BranchPoint {
                branch_id: sig(on),
                revision_signature: sig(at),
            })
            .into_iter()
            .collect(),
        ..Default::default()
    }
}

/// Adds a first-parent chain to the fake's graph: each of `names` the parent of the next, the
/// first one's parent `parent` (none for a root).
fn chain(fake: &FakeLore, parent: Option<&str>, names: &[String]) {
    let mut state = fake.state.lock().unwrap();
    let mut parent = parent.map(sig);
    for (number, name) in names.iter().enumerate() {
        let revision = ListedRevision {
            id: sig(name),
            commit_message: format!("commit {name}"),
            parent_self: parent.clone(),
            number: number as u64 + 1,
            ..Default::default()
        };
        state.graph.insert(name.as_bytes().to_vec(), revision);
        parent = Some(sig(name));
    }
}

fn names(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|i| format!("{prefix}{i}")).collect()
}

/// `main` m0..m{main-1} from the root; `feature` f0..f{feature-1} forked from `main` at m1.
fn forked(main: usize, feature: usize) -> (FakeLore, Branch, Branch) {
    let fake = FakeLore::default();
    chain(&fake, None, &names("m", main));
    chain(&fake, Some("m1"), &names("f", feature));
    let default = branch("main", &format!("m{}", main - 1), None);
    let forked = branch("feature", &format!("f{}", feature - 1), Some(("main", "m1")));
    fake.state.lock().unwrap().branches = vec![default.clone(), forked.clone()];
    (fake, default, forked)
}

#[tokio::test]
async fn each_call_carries_the_repository_its_token_and_its_request() {
    let (fake, _, _) = forked(4, 2);
    fake.state.lock().unwrap().revision = Some(Revision {
        signature: sig("m3"),
        ..Default::default()
    });
    let lore = lore_at(fake.serve(None).await);
    let tip = || RevisionRef::Signature(sig("m3"));

    let revision = lore.revision(&REPO, TOKEN, tip()).await.unwrap();
    assert_eq!(revision.signature, sig("m3"));
    lore.diff(&REPO, TOKEN, RevisionRef::Signature(sig("m2")), tip())
        .await
        .unwrap();
    let query = HistoryQuery {
        branch: Some(sig("main")),
        limit: 500,
        ..Default::default()
    };
    let page = lore.history(&REPO, TOKEN, query).await.unwrap();
    let ids: Vec<_> = page.revisions.iter().map(|r| r.id.clone()).collect();
    assert_eq!(ids, [sig("m3"), sig("m2"), sig("m1"), sig("m0")]);
    assert_eq!(page.revisions[0].commit_message, "commit m3");
    assert!(!page.more, "the walk reached the root");

    let methods = ["RevisionInfo", "RevisionDiff", "BranchRevisionList"];
    assert_eq!(fake.seen(), methods.map(seen).to_vec());
    let asked = fake.state.lock().unwrap().histories.clone();
    assert_eq!(
        asked[0].limit,
        Some(HISTORY_PAGE),
        "a limit past loreserver's page is clamped to it"
    );
}

#[tokio::test]
async fn a_history_page_stops_at_its_limit_and_says_there_is_more() {
    let (fake, _, _) = forked(5, 1);
    let lore = lore_at(fake.serve(None).await);

    let query = HistoryQuery {
        branch: Some(sig("main")),
        limit: 2,
        ..Default::default()
    };
    let page = lore.history(&REPO, TOKEN, query).await.unwrap();
    assert_eq!(page.revisions.len(), 2);
    assert!(page.more);
    // The next page starts at the last revision's parent.
    let source = page.revisions[1].parent_self.clone();
    let query = HistoryQuery {
        branch: Some(sig("main")),
        source,
        limit: 2,
        ..Default::default()
    };
    let page = lore.history(&REPO, TOKEN, query).await.unwrap();
    let ids: Vec<_> = page.revisions.iter().map(|r| r.id.clone()).collect();
    assert_eq!(ids, [sig("m2"), sig("m1")]);
}

#[tokio::test]
async fn ahead_and_behind_count_the_two_walks_from_the_fork_point() {
    let (fake, default, feature) = forked(4, 3);
    let lore = lore_at(fake.serve(None).await);

    let divergence = lore.divergence(&REPO, TOKEN, &feature, &default).await.unwrap();
    let ahead = Count {
        revisions: 3,
        more: false,
    };
    let behind = Count {
        revisions: 2,
        more: false,
    };
    assert_eq!(divergence, Some(Divergence { ahead, behind }));
    assert_eq!((ahead.label(), behind.label()), ("3".to_string(), "2".to_string()));

    let mut asked = fake.state.lock().unwrap().histories.clone();
    asked.sort_by_key(|request| request.branch.is_none());
    assert_eq!(
        asked[0].branch,
        Some(sig("feature")),
        "ahead walks the branch to its own fork point"
    );
    assert_eq!((asked[0].source.clone(), asked[0].target.clone()), (None, None));
    assert_eq!(asked[1].branch, None);
    assert_eq!(
        asked[1].source,
        Some(sig("m3")),
        "behind walks from the default branch's tip"
    );
    assert_eq!(asked[1].target, Some(sig("m1")), "behind stops at the fork point");
    assert!(asked.iter().all(|request| request.limit == Some(HISTORY_PAGE)));
}

#[tokio::test]
async fn a_walk_with_more_than_a_page_counts_as_100_plus() {
    let (fake, default, feature) = forked(150, 1);
    let lore = lore_at(fake.serve(None).await);

    let divergence = lore
        .divergence(&REPO, TOKEN, &feature, &default)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        divergence.behind,
        Count {
            revisions: 100,
            more: true
        }
    );
    assert_eq!(divergence.behind.label(), "100+");
    assert_eq!(divergence.ahead.label(), "1");
}

#[tokio::test]
async fn no_walk_for_the_default_branch_or_a_branch_forked_from_another() {
    let (fake, default, feature) = forked(4, 2);
    let lore = lore_at(fake.serve(None).await);
    let nested = branch("nested", "f1", Some(("feature", "f0")));

    assert_eq!(lore.divergence(&REPO, TOKEN, &default, &default).await.unwrap(), None);
    assert_eq!(lore.divergence(&REPO, TOKEN, &nested, &default).await.unwrap(), None);
    assert!(lore
        .divergence(&REPO, TOKEN, &feature, &default)
        .await
        .unwrap()
        .is_some());
    assert_eq!(fake.seen().len(), 2, "only the forked branch is walked");
}

#[tokio::test]
async fn a_merge_diff_reads_the_sources_own_changes_only_from_the_base_of_a_moved_target() {
    let fake = FakeLore::default();
    let header = |from, to, base| diff_header((sig("t"), from), (sig("s"), to), base);
    let own = vec![header(3, 4, None), change("own")];
    fake.state
        .lock()
        .unwrap()
        .diffs
        .insert((sig("b").to_vec(), sig("s").to_vec()), own);
    let lore = lore_at(fake.serve(None).await);
    let paths = |diff: &Diff| diff.changes.iter().map(|c| c.path.clone()).collect::<Vec<_>>();
    let heads = (sig("t").to_vec(), sig("s").to_vec());
    for (answer, changed, calls) in [
        (header(5, 4, Some(sig("b"))), vec!["own"], 2),
        (header(2, 4, None), vec!["theirs"], 1),
        (header(7, 4, None), vec!["theirs"], 1),
    ] {
        {
            let mut state = fake.state.lock().unwrap();
            state.diff_requests.clear();
            state.diffs.insert(heads.clone(), vec![answer, change("theirs")]);
        }
        let merge = lore.merge_diff(&REPO, TOKEN, sig("t"), sig("s")).await.unwrap();
        assert_eq!(paths(&merge.diff), ["theirs"]);
        assert_eq!(paths(&merge.changes.unwrap()), changed);
        assert_eq!(fake.state.lock().unwrap().diff_requests.len(), calls);
    }
}

#[tokio::test]
async fn an_ancestor_named_by_the_second_read_of_a_merge_diff_fails_it() {
    let fake = FakeLore::default();
    let header = |base| diff_header((sig("t"), 5), (sig("s"), 4), Some(sig(base)));
    {
        let mut state = fake.state.lock().unwrap();
        let first = vec![header("b"), change("theirs")];
        state.diffs.insert((sig("t").to_vec(), sig("s").to_vec()), first);
        let second = vec![header("older"), change("own")];
        state.diffs.insert((sig("b").to_vec(), sig("s").to_vec()), second);
    }
    let lore = lore_at(fake.serve(None).await);
    let merge = lore.merge_diff(&REPO, TOKEN, sig("t"), sig("s")).await.unwrap();
    assert!(matches!(merge.changes, Err(LoreError::Failed { .. })));
    assert_eq!(merge.diff.changes.len(), 1, "mergeability keeps the first read");
}

#[tokio::test]
async fn a_merge_base_is_the_header_s_or_the_older_of_two_revisions_one_of_which_holds_the_other() {
    let fake = FakeLore::default();
    let lore = lore_at(fake.serve(None).await);
    for (target, source, base, met) in [(5, 4, Some("b"), "b"), (2, 4, None, "t"), (7, 4, None, "s")] {
        let header = diff_header((sig("t"), target), (sig("s"), source), base.map(sig));
        let answer = vec![header, change("theirs")];
        let heads = (sig("t").to_vec(), sig("s").to_vec());
        fake.state.lock().unwrap().diffs.insert(heads, answer);
        let read = lore.merge_base(&REPO, TOKEN, sig("t"), sig("s")).await.unwrap();
        assert_eq!(read, Some(sig(met)));
    }
    let asked = fake.seen().len();
    let same = lore.merge_base(&REPO, TOKEN, sig("s"), sig("s")).await.unwrap();
    assert_eq!(
        (same, fake.seen().len()),
        (Some(sig("s")), asked),
        "equal heads ask nothing"
    );
    for (code, none) in [(tonic::Code::FailedPrecondition, true), (tonic::Code::Internal, false)] {
        fake.state.lock().unwrap().refuse_diff_from = Some((sig("t").to_vec(), code));
        let read = lore.merge_base(&REPO, TOKEN, sig("t"), sig("s")).await;
        assert_eq!(matches!(read, Ok(None)), none, "{code:?}: {read:?}");
    }
}

/// The script names each head after what was pushed: `SOURCE` and `TARGET` left `FORK`, `MERGED` is `SOURCE` with
/// `TARGET` merged in and `MERGED_TWICE` with `TARGET_LATER` too, `LANDED` merges that into the target; `GONE` left
/// `FORK` on a branch archived since.
#[tokio::test]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh portal-merges starts one and runs this"]
async fn a_real_loreserver_names_the_target_head_merged_into_a_source_as_their_merge_base() {
    let var = |name: &str| {
        std::env::var(name)
            .unwrap_or_else(|_| panic!("{name} is unset: run scripts/lore-live-test/loreserver.sh portal-merges"))
    };
    let head = |name: &str| Bytes::from(crate::pages_history::unhex(&var(&format!("LORE_TEST_{name}"))).unwrap());
    let lore = Lore::new(&var("LORE_TEST_URL").parse().unwrap(), None, Timeouts::DEFAULT).unwrap();
    let repository = RepositoryId::parse(&var("LORE_TEST_REPOSITORY_ID")).unwrap();
    let token = var("LORE_TEST_READ_TOKEN");
    for (target, source, base) in [
        ("FORK", "SOURCE", "FORK"),
        ("TARGET", "SOURCE", "FORK"),
        ("TARGET", "MERGED", "TARGET"),
        ("TARGET_LATER", "MERGED", "TARGET"),
        ("TARGET_LATER", "MERGED_TWICE", "TARGET_LATER"),
        ("LANDED", "MERGED_TWICE", "MERGED_TWICE"),
        ("TARGET", "FORK", "FORK"),
        ("TARGET_LATER", "GONE", "FORK"),
    ] {
        let read = lore.merge_base(&repository, &token, head(target), head(source)).await;
        assert_eq!(read.unwrap(), Some(head(base)), "{target} and {source}");
    }
    // How far the target moved past a source: its first-parent walk back to the fork, cut at what the source holds.
    let walk = async |from: &str| {
        let query = HistoryQuery {
            source: Some(head(from)),
            target: Some(head("FORK")),
            limit: HISTORY_PAGE,
            ..Default::default()
        };
        lore.history(&repository, &token, query).await.unwrap()
    };
    for (target, source, base, behind) in [
        ("TARGET", "SOURCE", "FORK", 1),
        ("TARGET_LATER", "MERGED", "TARGET", 1),
        // The base reached the target through the merge of the source, so it is not on the chain walked.
        ("LANDED", "MERGED_TWICE", "MERGED_TWICE", 1),
    ] {
        let counted = not_held(&walk(target).await, &head(base), &walk(source).await);
        assert_eq!(
            (counted.revisions, counted.more),
            (behind, false),
            "{target} past {source}"
        );
    }
    let paths = async |from: &str, to: &str| {
        let (from, to) = (RevisionRef::Signature(head(from)), RevisionRef::Signature(head(to)));
        let diff = lore.diff(&repository, &token, from, to).await.unwrap();
        let files = diff.changes.iter().filter(|c| c.node_type() == NodeType::File);
        let mut paths: Vec<_> = files.map(|c| c.path.clone()).collect();
        paths.sort();
        paths
    };
    let (a, b) = ("Content/Maps/a.umap", "Content/Maps/b.umap");
    assert_eq!(
        paths("FORK", "MERGED").await,
        [a, "Texts/one.txt"],
        "the target's file too"
    );
    assert_eq!(paths("TARGET", "MERGED").await, [a]);
    assert_eq!(paths("TARGET_LATER", "MERGED_TWICE").await, [a, b]);
    assert_eq!(paths("FORK", "GONE").await, ["Texts/two.txt"]);
    let landed = RevisionRef::Signature(head("LANDED"));
    let landed = lore.revision(&repository, &token, landed).await.unwrap();
    assert_eq!(landed.parent_self.unwrap().signature, head("TARGET_LATER"));
}

fn change(path: &str) -> RevisionDiffResponse {
    RevisionDiffResponse {
        payload: Some(Payload::Change(DiffChange {
            path: path.to_string(),
            ..Default::default()
        })),
    }
}

#[tokio::test]
async fn a_diff_skips_its_header_and_is_cut_at_the_cap() {
    let fake = FakeLore::default();
    let header = RevisionDiffHeader {
        signature_to: sig("m3"),
        ..Default::default()
    };
    let mut answers = vec![RevisionDiffResponse {
        payload: Some(Payload::Header(header)),
    }];
    answers.extend((0..DIFF_CAP).map(|i| change(&format!("file{i}"))));
    fake.state.lock().unwrap().diff = answers.clone();
    let lore = lore_at(fake.serve(None).await);
    let to = || RevisionRef::Signature(sig("m3"));

    let whole = lore
        .diff(&REPO, TOKEN, RevisionRef::Signature(sig("m2")), to())
        .await
        .unwrap();
    assert_eq!(whole.changes.len(), DIFF_CAP);
    assert!(!whole.cut, "a diff of exactly the cap is whole");

    answers.push(change("one-too-many"));
    fake.state.lock().unwrap().diff = answers;
    let cut = lore
        .diff(&REPO, TOKEN, RevisionRef::Signature(sig("m2")), to())
        .await
        .unwrap();
    assert_eq!(cut.changes.len(), DIFF_CAP);
    assert!(cut.cut);
    assert!(cut.changes.iter().all(|c| c.path != "one-too-many"));
}

fn linked(path: &str) -> DiffChange {
    DiffChange {
        path: path.to_string(),
        link_repository_index: 1,
        ..Default::default()
    }
}

fn conflict(from: DiffChange, to: DiffChange) -> RevisionDiffResponse {
    RevisionDiffResponse {
        payload: Some(Payload::Conflict(DiffConflict {
            change_from: Some(from),
            change_to: Some(to),
        })),
    }
}

#[tokio::test]
async fn a_diff_keeps_a_link_mount_as_a_link_and_drops_the_rest_of_a_linked_repository_before_the_cap() {
    let fake = FakeLore::default();
    let linked_repo = RepositoryId([9; 16]);
    let partition = DiffPartition {
        index: 1,
        link_partition: Bytes::copy_from_slice(&linked_repo.0),
    };
    let mut answers = vec![RevisionDiffResponse {
        payload: Some(Payload::Partition(partition)),
    }];
    answers.push(RevisionDiffResponse {
        payload: Some(Payload::Change(linked("lib/linked.txt"))),
    });
    let here = || DiffChange {
        path: "both.txt".to_string(),
        ..Default::default()
    };
    answers.push(conflict(linked("lib/both.txt"), here()));
    answers.push(conflict(here(), linked("lib/both.txt")));
    // A re-pin as loreserver sends it: the mount, LINK-typed, `Keep`, under the linked index.
    let pin = DiffChange {
        node_type: NodeType::Link as i32,
        action: Action::Keep as i32,
        ..linked("lib")
    };
    answers.push(RevisionDiffResponse {
        payload: Some(Payload::Change(pin)),
    });
    answers.extend((2..DIFF_CAP).map(|i| change(&format!("file{i}"))));
    answers.push(conflict(here(), here()));
    fake.state.lock().unwrap().diff = answers;
    let lore = lore_at(fake.serve(None).await);

    let diff = lore
        .diff(
            &REPO,
            TOKEN,
            RevisionRef::Signature(sig("m2")),
            RevisionRef::Signature(sig("m3")),
        )
        .await;
    let diff = diff.unwrap();
    let linked_kept: Vec<_> = diff.changes.iter().filter(|c| c.link_repository_index != 0).collect();
    assert!(linked_kept.is_empty(), "{linked_kept:?}");
    assert_eq!(diff.changes.len(), DIFF_CAP - 2);
    assert_eq!(
        diff.conflicts.len(),
        1,
        "a conflict with either half linked is dropped whole"
    );
    let link = Link {
        path: "lib".to_string(),
        repository: Some(linked_repo),
        tracking: false,
    };
    assert_eq!(
        diff.links,
        vec![LinkChange {
            link,
            action: Action::Keep
        }]
    );
    assert!(
        !diff.cut,
        "linked content does not count against the cap, the link does"
    );
    assert_eq!(
        fake.seen(),
        vec![seen("RevisionDiff")],
        "no call names a linked partition"
    );
}

fn nested(path: &str) -> DiffChange {
    DiffChange {
        node_type: NodeType::Link as i32,
        link_repository_index: 2,
        ..change_at(path)
    }
}

fn mount(path: &str, index: u32) -> RevisionDiffResponse {
    let change = DiffChange {
        node_type: NodeType::Link as i32,
        link_repository_index: index,
        ..change_at(path)
    };
    RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }
}

fn change_at(path: &str) -> DiffChange {
    DiffChange {
        path: path.to_string(),
        ..Default::default()
    }
}

fn partition(index: u32, repository: RepositoryId) -> RevisionDiffResponse {
    let announcement = DiffPartition {
        index,
        link_partition: Bytes::copy_from_slice(&repository.0),
    };
    RevisionDiffResponse {
        payload: Some(Payload::Partition(announcement)),
    }
}

#[tokio::test]
async fn a_link_change_counts_against_the_diff_cap() {
    let fake = FakeLore::default();
    let mut answers = vec![partition(1, RepositoryId([9; 16])), mount("lib", 1)];
    answers.extend((1..DIFF_CAP).map(|i| change(&format!("file{i}"))));
    fake.state.lock().unwrap().diff = answers.clone();
    let lore = lore_at(fake.serve(None).await);
    let diff = || {
        lore.diff(
            &REPO,
            TOKEN,
            RevisionRef::Signature(sig("m2")),
            RevisionRef::Signature(sig("m3")),
        )
    };

    let whole = diff().await.unwrap();
    assert_eq!(
        (whole.links.len(), whole.changes.len(), whole.cut),
        (1, DIFF_CAP - 1, false)
    );

    answers.push(change("one-too-many"));
    fake.state.lock().unwrap().diff = answers;
    let cut = diff().await.unwrap();
    assert!(cut.cut, "the link and the cap's other changes fill it");
    assert_eq!(cut.changes.len(), DIFF_CAP - 1);
}

#[tokio::test]
async fn a_diff_drops_linked_content_and_a_link_or_conflict_nested_under_a_mount() {
    let fake = FakeLore::default();
    let lib = RepositoryId([9; 16]);
    let answers = vec![
        partition(1, lib),
        partition(2, RepositoryId([8; 16])),
        mount("lib", 1),
        // A link mounted in the linked repository: nested, so never shown (D12 Q19).
        mount("lib/vendor", 2),
        // Content of the linked repository, judged by its index.
        RevisionDiffResponse {
            payload: Some(Payload::Change(linked("lib/notes.txt"))),
        },
        // A conflict on the nested link: a half that is a link under a mount.
        conflict(nested("lib/vendor"), nested("lib/vendor")),
        mount("zero", 0),
        change("own.txt"),
    ];
    fake.state.lock().unwrap().diff = answers;
    let lore = lore_at(fake.serve(None).await);

    let diff = lore
        .diff(
            &REPO,
            TOKEN,
            RevisionRef::Signature(sig("m2")),
            RevisionRef::Signature(sig("m3")),
        )
        .await;
    let diff = diff.unwrap();
    let paths: Vec<_> = diff.changes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, vec!["own.txt"]);
    assert!(diff.conflicts.is_empty(), "{:?}", diff.conflicts);
    let lib = Link {
        path: "lib".to_string(),
        repository: Some(lib),
        tracking: false,
    };
    // A mount at index 0 names no announced repository: the view's "linked from another" note.
    let zero = Link {
        path: "zero".to_string(),
        repository: None,
        tracking: false,
    };
    let action = Action::default();
    assert_eq!(
        diff.links,
        vec![LinkChange { link: lib, action }, LinkChange { link: zero, action }]
    );
}

#[tokio::test]
async fn a_diff_keeps_the_old_path_of_a_moved_mount_and_the_own_paths_of_a_hidden_conflict() {
    let fake = FakeLore::default();
    let moved = DiffChange {
        node_type: NodeType::Link as i32,
        path_from: "old/lib".to_string(),
        ..change_at("lib")
    };
    let own = DiffChange {
        path_from: "Maps/Was.umap".to_string(),
        ..change_at("Maps/A.umap")
    };
    let answers = vec![
        partition(1, RepositoryId([9; 16])),
        RevisionDiffResponse {
            payload: Some(Payload::Change(moved)),
        },
        conflict(linked("lib/A.umap"), own),
    ];
    fake.state.lock().unwrap().diff = answers;
    let lore = lore_at(fake.serve(None).await);

    let diff = lore
        .diff(
            &REPO,
            TOKEN,
            RevisionRef::Signature(sig("m2")),
            RevisionRef::Signature(sig("m3")),
        )
        .await;
    let diff = diff.unwrap();
    assert_eq!(
        (diff.links.len(), diff.conflicts.len(), diff.hidden_conflicts),
        (1, 0, 1)
    );
    assert_eq!(diff.other_paths, ["old/lib", "Maps/A.umap", "Maps/Was.umap"]);
}

#[tokio::test]
async fn a_deleted_mount_is_no_mount_and_an_own_folder_added_at_its_path_is_kept() {
    // Lore walks a link replaced by an own folder as a delete and an add; the deleted link keeps its
    // LINK type and its index (revision.rs:978-981).
    let fake = FakeLore::default();
    let deleted = DiffChange {
        node_type: NodeType::Link as i32,
        link_repository_index: 1,
        action: Action::Delete as i32,
        ..change_at("m")
    };
    let added = DiffChange {
        action: Action::Add as i32,
        ..change_at("m/x.txt")
    };
    let answers = vec![
        partition(1, RepositoryId([9; 16])),
        RevisionDiffResponse {
            payload: Some(Payload::Change(deleted)),
        },
        RevisionDiffResponse {
            payload: Some(Payload::Change(added)),
        },
        conflict(change_at("m/y.txt"), change_at("m/y.txt")),
    ];
    fake.state.lock().unwrap().diff = answers;
    let lore = lore_at(fake.serve(None).await);

    let diff = lore
        .diff(
            &REPO,
            TOKEN,
            RevisionRef::Signature(sig("m2")),
            RevisionRef::Signature(sig("m3")),
        )
        .await;
    let diff = diff.unwrap();
    let paths: Vec<_> = diff.changes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, vec!["m/x.txt"]);
    assert_eq!(diff.conflicts.len(), 1, "{:?}", diff.conflicts);
    let link = Link {
        path: "m".to_string(),
        repository: Some(RepositoryId([9; 16])),
        tracking: false,
    };
    assert_eq!(
        diff.links,
        vec![LinkChange {
            link,
            action: Action::Delete
        }]
    );
}

#[tokio::test]
async fn a_re_pinned_link_sent_twice_is_one_link_change_and_counts_once_against_the_cap() {
    // A two-way diff sends a re-pin as the pin change and again as the walk's Modify.
    let fake = FakeLore::default();
    let pin = || {
        let change = DiffChange {
            node_type: NodeType::Link as i32,
            action: Action::Keep as i32,
            ..linked("lib")
        };
        RevisionDiffResponse {
            payload: Some(Payload::Change(change)),
        }
    };
    let mut answers = vec![partition(1, RepositoryId([9; 16])), pin(), pin()];
    answers.extend((1..DIFF_CAP).map(|i| change(&format!("file{i}"))));
    fake.state.lock().unwrap().diff = answers;
    let lore = lore_at(fake.serve(None).await);

    let diff = lore
        .diff(
            &REPO,
            TOKEN,
            RevisionRef::Signature(sig("m2")),
            RevisionRef::Signature(sig("m3")),
        )
        .await;
    let diff = diff.unwrap();
    let link = Link {
        path: "lib".to_string(),
        repository: Some(RepositoryId([9; 16])),
        tracking: false,
    };
    assert_eq!(
        diff.links,
        vec![LinkChange {
            link,
            action: Action::Keep
        }]
    );
    assert_eq!(
        (diff.changes.len(), diff.cut),
        (DIFF_CAP - 1, false),
        "the link counts once"
    );
}

#[tokio::test]
async fn a_revision_loreserver_does_not_have_is_not_found() {
    let fake = FakeLore::default();
    let lore = lore_at(fake.serve(None).await);
    let answer = lore.revision(&REPO, TOKEN, RevisionRef::Signature(sig("gone"))).await;
    assert!(matches!(answer, Err(LoreError::NotFound)), "{answer:?}");
}

#[tokio::test]
async fn a_revision_info_answer_with_no_revision_is_a_failure_not_a_not_found() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().hollow = Some("RevisionInfo");
    let lore = lore_at(fake.serve(None).await);
    let answer = lore.revision(&REPO, TOKEN, RevisionRef::Signature(sig("gone"))).await;
    assert!(matches!(answer, Err(LoreError::Failed { .. })), "{answer:?}");
}

#[tokio::test]
async fn a_stalled_server_times_out_each_call_into_the_retry_page() {
    let (fake, default, feature) = forked(4, 2);
    fake.state.lock().unwrap().stall = true;
    let addr = fake.serve(None).await;
    let timeouts = Timeouts {
        connect: Duration::from_secs(10),
        request: Duration::from_millis(300),
    };
    let lore = Lore::new(&Url::parse(&format!("http://{addr}")).unwrap(), None, timeouts).unwrap();
    let at = || RevisionRef::Signature(sig("m3"));

    // The server never answers, so the bound is the only way each call ends.
    let errors = [
        stalled(lore.revision(&REPO, TOKEN, at())).await,
        stalled(lore.diff(&REPO, TOKEN, at(), at())).await,
        stalled(lore.history(&REPO, TOKEN, HistoryQuery::default())).await,
        stalled(lore.divergence(&REPO, TOKEN, &feature, &default)).await,
    ];
    for error in errors {
        assert!(matches!(error, LoreError::Timeout), "{error:?}");
    }
}

async fn stalled<T: std::fmt::Debug>(call: impl Future<Output = Result<T, LoreError>>) -> LoreError {
    tokio::time::timeout(Duration::from_secs(30), call)
        .await
        .expect("bounded")
        .expect_err("stalled")
}
