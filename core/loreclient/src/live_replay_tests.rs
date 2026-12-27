//! Reverts and cherry-picks built and pushed against a stock loreserver: `scripts/lore-live-test/loreserver.sh
//! loreclient replay`. The `lore` CLI makes the revisions ours are compared with.

use super::live_support::*;
use super::*;

fn replay_of(direction: Direction, revision: [u8; 32], onto: Branch) -> Replay {
    Replay {
        direction,
        revision,
        onto,
        person: "writer".to_owned(),
        message: "replayed".to_owned(),
    }
}

async fn build(
    repository: &Repository,
    direction: Direction,
    revision: [u8; 32],
    onto: &str,
) -> Result<Replayed, ReplayError> {
    let onto = repository.branch_head(onto).await.expect("onto");
    repository.build_replay(&replay_of(direction, revision, onto)).await
}

async fn head(repository: &Repository, branch: &str) -> [u8; 32] {
    repository.branch_head(branch).await.expect("head").head
}

fn hex(revision: [u8; 32]) -> String {
    revision.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn clash(path: &str, kind: ClashKind) -> Clash {
    Clash {
        path: path.to_owned(),
        kind,
    }
}

fn clashing(built: Result<Replayed, ReplayError>) -> Vec<Clash> {
    match built {
        Err(ReplayError::Clashes(clashes)) => clashes,
        other => panic!("{other:?}"),
    }
}

/// Has the CLI do the same on a branch of its own at the head of `onto`, lands ours on another, and fails where
/// the two differ. Answers ours.
async fn as_the_cli(
    live: &Live,
    repository: &Repository,
    direction: Direction,
    revision: [u8; 32],
    onto: &str,
    name: &str,
) -> Replayed {
    let writer = token("writer", WRITE, "*");
    live.branch(onto, &format!("{name}-cli"));
    let verb = match direction {
        Direction::Revert => "revert",
        Direction::CherryPick => "cherry-pick",
    };
    live.lore_as(&writer, &["revision", verb, &hex(revision), "--message", "replayed"]);
    live.lore_as(&writer, &["push"]);

    let start = repository.branch_head(onto).await.expect("onto");
    let new = NewBranch {
        id: id_of(name),
        name: format!("{name}-ours"),
        from: start.clone(),
        person: "writer".to_owned(),
    };
    let branch = repository.create_branch(&new).await.expect("create");
    let replayed = repository
        .build_replay(&replay_of(direction, revision, branch.clone()))
        .await
        .expect("build");
    let push = push_change_of(&change_on(branch, Vec::new()), &replayed.built);
    let landed = repository.push_change(&push).await.expect("push");
    assert_eq!(landed.revision, replayed.built.revision);
    assert_eq!(landed.number, replayed.built.number);
    assert_eq!(replayed.built.onto, start.head);
    assert_eq!(head(repository, onto).await, start.head, "{onto} moved");
    let theirs = head(repository, &format!("{name}-cli")).await;
    assert_same(repository, landed.revision, theirs, &[]).await;
    replayed
}

/// An id of this name's own.
fn id_of(name: &str) -> [u8; 16] {
    let digest = lore_storage::hash::hash_slice(name.as_bytes());
    digest.data()[..16].try_into().expect("16 bytes")
}

/// The branch merged the replayed revision in and changed the file again, which Lore's own comparison takes for settled.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_replay_keeps_a_conflict_over_a_revision_merged_in_before() {
    let live = Live::new("replay-merged");
    live.write("both.txt", "base\n");
    live.write("other.txt", "base\n");
    live.save("base");
    live.branch("main", "topic");
    live.write("topic.txt", "topic\n");
    live.save("topic");
    live.switch("main");
    live.write("both.txt", "replayed\n");
    live.write("other.txt", "replayed\n");
    live.save("replayed");
    let repository = live.open("writer", WRITE).await;
    let revision = head(&repository, "main").await;
    live.switch("topic");
    live.lore(&["branch", "merge", "main", "--message", "merged"]);
    live.lore(&["push"]);
    live.write("both.txt", "changed again\n");
    live.save("again");

    for direction in [Direction::Revert, Direction::CherryPick] {
        let built = build(&repository, direction, revision, "topic").await;
        assert_eq!(
            clashing(built),
            [clash("both.txt", ClashKind::Conflict)],
            "{direction:?}"
        );
    }
}

const LINES: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];

/// The lines with `changed` at each of `at`.
fn lines(at: &[(usize, &str)]) -> String {
    let mut lines = LINES;
    for (index, changed) in at {
        lines[*index] = changed;
    }
    lines.join("\n") + "\n"
}

/// `main` and `release` with files to change, each with a change of its own to `text.txt`.
fn started(what: &str) -> Live {
    let live = Live::new(what);
    live.write("text.txt", lines(&[]));
    live.write("Folder/gone.bin", [0u8, 159, 146, 150]);
    live.write("Folder/old.txt", "moved\n");
    live.write("tagged.txt", "tagged\n");
    live.save("base");
    live.branch("main", "release");
    live.write("text.txt", lines(&[(8, "release")]));
    live.save("release");
    live.switch("main");
    live
}

/// Edits, adds, deletes, moves and tags a file each.
fn change_everything(live: &Live) {
    live.write("text.txt", lines(&[(0, "changed")]));
    live.write("New/added.bin", [0u8, 1, 2, 255]);
    live.write("tagged.txt", "tagged again\n");
    live.remove("Folder/gone.bin");
    live.lore(&["stage", "--scan", "."]);
    live.rename("Folder/old.txt", "Folder/new.txt");
    live.lore(&["stage", "move", "Folder/old.txt", "Folder/new.txt"]);
    live.lore(&["file", "metadata", "set", "tagged.txt", "origin", "studio"]);
}

const EVERYTHING: [&str; 7] = [
    "Folder/gone.bin",
    "Folder/new.txt",
    "Folder/old.txt",
    "New",
    "New/added.bin",
    "tagged.txt",
    "text.txt",
];

/// Reverts `revision` on `main`, which changed the text since, and repeats it on `release`.
async fn both_ways(live: &Live, repository: &Repository, revision: [u8; 32], original: Original) {
    live.write("text.txt", lines(&[(0, "changed"), (4, "later")]));
    live.save("later");
    let reverted = as_the_cli(live, repository, Direction::Revert, revision, "main", "revert").await;
    let picked = as_the_cli(live, repository, Direction::CherryPick, revision, "release", "pick").await;
    for replayed in [&reverted, &picked] {
        assert_eq!(replayed.built.paths, EVERYTHING);
        assert_eq!(replayed.original, original);
    }
    assert_eq!(repository.original(revision).await.expect("original"), original);

    // The CLI takes both over and finds the text merged.
    for (branch, text) in [
        ("revert-ours", lines(&[(4, "later")])),
        ("pick-ours", lines(&[(0, "changed"), (8, "release")])),
    ] {
        live.switch(branch);
        let held = std::fs::read_to_string(live.dir.join("text.txt")).expect("text.txt");
        assert_eq!(held.replace("\r\n", "\n"), text, "{branch}");
    }
    assert!(live.dir.join("Folder/new.txt").exists() && !live.dir.join("Folder/gone.bin").exists());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_replay_of_a_plain_revision_is_the_one_the_cli_makes() {
    let live = started("replay-plain");
    change_everything(&live);
    live.commit("everything");
    let repository = live.open("writer", WRITE).await;
    let revision = head(&repository, "main").await;
    let original = Original {
        number: 2,
        author: Some("admin".to_owned()),
        message: "everything".to_owned(),
    };
    both_ways(&live, &repository, revision, original).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_replay_of_a_merge_is_taken_against_its_first_parent() {
    let live = started("replay-merge");
    live.branch("main", "topic");
    change_everything(&live);
    live.commit("everything");
    live.switch("main");
    live.write("main.txt", "only on main\n");
    live.save("main");
    live.lore(&["branch", "merge", "topic", "--message", "merged"]);
    live.lore(&["push"]);
    let repository = live.open("writer", WRITE).await;
    let revision = head(&repository, "main").await;
    let original = Original {
        number: 3,
        author: Some("admin".to_owned()),
        message: "merged".to_owned(),
    };
    both_ways(&live, &repository, revision, original).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_replay_of_a_squash_holds_all_it_brought() {
    let live = started("replay-squash");
    live.branch("main", "topic");
    live.write("text.txt", lines(&[(0, "first")]));
    live.save("first");
    change_everything(&live);
    live.commit("everything");
    live.switch("main");
    let repository = live.open("writer", WRITE).await;
    let mut squash = merge_of(&repository, "topic", "main").await;
    squash.squash = true;
    let built = repository.build_merge(&squash).await.expect("build a squash");
    repository.push_merge(&push_of(&squash, &built)).await.expect("push");
    live.lore(&["sync"]);
    let original = Original {
        number: 2,
        author: Some("writer".to_owned()),
        message: squash.message.clone(),
    };
    both_ways(&live, &repository, built.revision, original).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_replay_names_every_path_it_cannot_settle() {
    let live = Live::new("replay-conflicts");
    live.write("both.txt", "base\n");
    live.write("both.bin", [0u8, 159, 146, 150, 1]);
    live.write("deleted.txt", "base\n");
    live.write("fine.txt", "base\n");
    live.save("base");
    live.write("both.txt", "replayed\n");
    live.write("both.bin", [0u8, 159, 146, 150, 2]);
    live.write("deleted.txt", "replayed\n");
    live.write("fine.txt", "replayed\n");
    live.save("replayed");
    let repository = live.open("writer", WRITE).await;
    let revision = head(&repository, "main").await;
    live.write("both.txt", "later\n");
    live.write("both.bin", [0u8, 159, 146, 150, 3]);
    live.remove("deleted.txt");
    live.save("later");
    let before = head(&repository, "main").await;
    for direction in [Direction::Revert, Direction::CherryPick] {
        let built = build(&repository, direction, revision, "main").await;
        let expected = [
            clash("both.bin", ClashKind::Binary),
            clash("both.txt", ClashKind::Conflict),
            clash("deleted.txt", ClashKind::Conflict),
        ];
        assert_eq!(clashing(built), expected, "{direction:?}");
    }
    assert_eq!(head(&repository, "main").await, before);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_replay_refuses_what_changes_nothing() {
    let live = Live::new("replay-nothing");
    live.write("text.txt", lines(&[]));
    live.write("other.txt", "base\n");
    live.save("base");
    let repository = live.open("writer", WRITE).await;
    let first = head(&repository, "main").await;
    for direction in [Direction::Revert, Direction::CherryPick] {
        let built = build(&repository, direction, first, "main").await;
        assert!(matches!(built, Err(ReplayError::FirstRevision)), "{built:?}");
    }

    live.branch("main", "before");
    live.switch("main");
    live.write("text.txt", lines(&[(0, "changed")]));
    live.write("other.txt", "changed\n");
    live.save("replayed");
    let revision = head(&repository, "main").await;
    let nothing = |built: Result<Replayed, ReplayError>| {
        assert!(matches!(built, Err(ReplayError::NothingToChange)), "{built:?}");
    };
    nothing(build(&repository, Direction::CherryPick, revision, "main").await);
    nothing(build(&repository, Direction::Revert, revision, "before").await);
    // The change is still there beside a later one of the same file.
    live.write("text.txt", lines(&[(0, "changed"), (8, "later")]));
    live.save("later");
    nothing(build(&repository, Direction::CherryPick, revision, "main").await);

    // Only what is left of it to undo is named.
    live.write("other.txt", "base\n");
    live.save("half undone");
    let built = build(&repository, Direction::Revert, revision, "main").await;
    assert_eq!(built.expect("the other half").built.paths, ["text.txt"]);

    let foreign = Live::new("replay-foreign");
    foreign.write("a.txt", "a\n");
    foreign.save("a");
    foreign.write("a.txt", "b\n");
    foreign.save("b");
    let elsewhere = head(&foreign.open("writer", WRITE).await, "main").await;
    for unknown in [elsewhere, [0; 32], [7; 32]] {
        let built = build(&repository, Direction::CherryPick, unknown, "main").await;
        assert!(matches!(built, Err(ReplayError::UnknownRevision)), "{built:?}");
        let original = repository.original(unknown).await;
        assert!(matches!(original, Err(ReplayError::UnknownRevision)), "{original:?}");
    }
}

/// Undoing a folder leaves the file somebody put into it since.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_replay_keeps_a_later_file_in_an_undone_folder() {
    let live = Live::new("replay-folder");
    live.write("base.txt", "base\n");
    live.save("base");
    live.write("New/undone.txt", "undone\n");
    live.save("folder");
    let repository = live.open("writer", WRITE).await;
    let revision = head(&repository, "main").await;
    live.write("New/later.txt", "later\n");
    live.save("later");
    let replayed = as_the_cli(&live, &repository, Direction::Revert, revision, "main", "folder").await;
    assert_eq!(replayed.built.paths, ["New/undone.txt"]);
    let picture = picture(&repository, replayed.built.revision).await;
    assert!(
        picture.iter().any(|line| line.starts_with("/New/later.txt ")),
        "{picture:#?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_replay_refuses_a_changed_link() {
    let library = Live::new("replay-library");
    library.write("lib.txt", "lib\n");
    library.save("lib");
    let live = Live::new("replay-link");
    live.write("a.txt", "a\n");
    live.save("base");
    live.write("a.txt", "changed\n");
    live.lore(&["stage", "--scan", "."]);
    live.lore(&["link", "add", "Lib", &library.name, "/"]);
    live.commit("link");
    let repository = live.open("writer", WRITE).await;
    let revision = head(&repository, "main").await;
    live.write("a.txt", "later\n");
    live.save("later");
    let built = build(&repository, Direction::Revert, revision, "main").await;
    assert_eq!(clashing(built), [clash("Lib", ClashKind::Link)]);
    // A link the revision did not touch is in nobody's way.
    let later = head(&repository, "main").await;
    let built = build(&repository, Direction::Revert, later, "main").await;
    assert_eq!(built.expect("build").built.paths, ["a.txt"]);
}
