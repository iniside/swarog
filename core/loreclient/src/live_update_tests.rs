//! Updates of a branch from its target, built and pushed against a stock loreserver:
//! `scripts/lore-live-test/loreserver.sh loreclient update`. An update is the merge of `main` into `topic`.

use super::live_support::*;
use super::*;

/// `topic` and `main` each changed a file since they parted, and `main` moved another.
fn parted(what: &str) -> Live {
    let live = Live::new(what);
    for path in ["topic.txt", "main.txt", "old.txt", "both.txt"] {
        live.write(path, "base\n");
    }
    live.save("base");
    live.branch("main", "topic");
    live.write("topic.txt", "changed\n");
    live.save("topic");
    live.switch("main");
    live.write("main.txt", "changed\n");
    live.lore(&["stage", "--scan", "."]);
    live.rename("old.txt", "new.txt");
    live.lore(&["stage", "move", "old.txt", "new.txt"]);
    live.commit("main");
    live
}

async fn update_of(repository: &Repository) -> Merge {
    merge_of(repository, "main", "topic").await
}

fn push_update_of(update: &Merge, built: &Built) -> Push {
    Push {
        source_branch: None,
        ..push_of(update, built)
    }
}

async fn head(repository: &Repository, branch: &str) -> [u8; 32] {
    repository.branch_head(branch).await.expect("head").head
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_update_is_the_one_the_cli_makes() {
    let live = parted("update");
    live.branch("topic", "by-cli");
    let writer = token("writer", WRITE, "*");
    live.lore_as(&writer, &["branch", "merge", "main", "--message", "merged"]);
    live.lore_as(&writer, &["push"]);

    let repository = live.open("writer", WRITE).await;
    let update = update_of(&repository).await;
    let built = repository.build_merge(&update).await.expect("build");
    assert_eq!(built.onto, update.target.head);
    assert_eq!(built.paths, ["main.txt", "new.txt", "old.txt"]);
    let push = push_update_of(&update, &built);
    let landed = repository.push_merge(&push).await.expect("push");
    assert_eq!(landed.revision, built.revision);
    assert_eq!(repository.push_merge(&push).await.expect("push again"), landed);
    assert_eq!(head(&repository, "topic").await, built.revision);
    assert_eq!(head(&repository, "main").await, update.source.head, "main moved");
    assert_same(&repository, built.revision, head(&repository, "by-cli").await, &[]).await;

    let again = repository.build_merge(&update_of(&repository).await).await;
    assert!(matches!(again, Err(BuildError::NothingToMerge)), "{again:?}");

    // The updated branch still merges, with its own work alone.
    let merge = merge_of(&repository, "topic", "main").await;
    let built = repository.build_merge(&merge).await.expect("build the merge");
    assert_eq!(built.paths, ["topic.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_update_with_a_conflict_is_refused_with_its_path() {
    let live = parted("update-conflict");
    for branch in ["topic", "main"] {
        live.switch(branch);
        live.write("both.txt", format!("{branch}\n"));
        live.save("both");
    }
    let repository = live.open("writer", WRITE).await;
    let update = update_of(&repository).await;
    match repository.build_merge(&update).await {
        Err(BuildError::Clashes(clashes)) => assert_eq!(
            clashes,
            [Clash {
                path: "both.txt".to_owned(),
                kind: ClashKind::Conflict
            }]
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(head(&repository, "topic").await, update.target.head);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_update_stops_when_its_branch_moved_and_not_when_main_did() {
    let live = parted("update-moved");
    let repository = live.open("writer", WRITE).await;
    let update = update_of(&repository).await;
    let built = repository.build_merge(&update).await.expect("build");
    let push = push_update_of(&update, &built);
    live.switch("topic");
    live.write("topic.txt", "changed twice\n");
    live.save("more on topic");
    let moved = head(&repository, "topic").await;
    let refused = repository.push_merge(&push).await;
    assert!(
        matches!(refused, Err(PushError::NotSent(PushRefusal::Moved))),
        "{refused:?}"
    );
    let refused = repository.send_push_scoped(&push).await;
    assert!(
        matches!(refused, Err(PushError::Refused(PushRefusal::Moved))),
        "{refused:?}"
    );
    assert_eq!(head(&repository, "topic").await, moved);

    let update = update_of(&repository).await;
    let built = repository.build_merge(&update).await.expect("build");
    live.switch("main");
    live.write("main.txt", "changed twice\n");
    live.save("more on main");
    repository
        .push_merge(&push_update_of(&update, &built))
        .await
        .expect("push");
    assert_eq!(head(&repository, "topic").await, built.revision);
    let rest = repository
        .build_merge(&update_of(&repository).await)
        .await
        .expect("the rest");
    assert_eq!(rest.paths, ["main.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_update_stops_at_a_lock_on_its_own_branch_alone() {
    let live = parted("update-locks");
    let repository = live.open("writer", WRITE).await;
    let update = update_of(&repository).await;
    let built = repository.build_merge(&update).await.expect("build");
    let push = push_update_of(&update, &built);
    let (other, writer) = (token("other", WRITE, "*"), token("writer", WRITE, "*"));
    let lock = |token: &str, verb: &str, path: &str, branch: &str| {
        live.switch(branch);
        live.lore_as(token, &["lock", verb, "--branch", branch, path]);
    };
    lock(&other, "acquire", "main.txt", "main");
    lock(&other, "acquire", "topic.txt", "topic");
    lock(&writer, "acquire", "main.txt", "topic");
    repository.check_push_scoped(&push).await.expect("no lock in the way");
    // A merge of the same revision stops at the lock on the branch it takes from.
    let as_merge = repository.check_push_scoped(&push_of(&update, &built)).await;
    assert!(matches!(as_merge, Err(PushRefusal::Locked(_))), "{as_merge:?}");

    // main moved this file, the topic still has it under its old path.
    lock(&other, "acquire", "old.txt", "topic");
    match repository.push_merge(&push).await {
        Err(PushError::NotSent(PushRefusal::Locked(locks))) => assert_eq!(
            locks,
            [Lock {
                path: "old.txt".to_owned(),
                owner: "other".to_owned(),
                branch: update.target.id
            }]
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(head(&repository, "topic").await, update.target.head);
    lock(&other, "release", "old.txt", "topic");
    repository.push_merge(&push).await.expect("push");
    assert_eq!(head(&repository, "topic").await, built.revision);
}

/// Sent at once and past our own look at the head, so loreserver alone decides.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_update_pushed_twice_on_one_head_lands_once() {
    let live = parted("update-twice");
    let repository = live.open("writer", WRITE).await;
    let mut update = update_of(&repository).await;
    let first = repository.build_merge(&update).await.expect("build");
    update.message = "merged by the second press".to_owned();
    let second = repository.build_merge(&update).await.expect("build");
    assert_ne!(first.revision, second.revision);
    let (one, two) = (push_update_of(&update, &first), push_update_of(&update, &second));
    let answers = tokio::join!(repository.send_push_scoped(&one), repository.send_push_scoped(&two));
    let landed = match answers {
        (Ok(landed), Err(PushError::Refused(PushRefusal::Moved)))
        | (Err(PushError::Refused(PushRefusal::Moved)), Ok(landed)) => landed,
        other => panic!("{other:?}"),
    };
    assert_eq!(head(&repository, "topic").await, landed.revision);
}
