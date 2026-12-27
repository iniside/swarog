//! Branches created and changes pushed against a stock loreserver:
//! `scripts/lore-live-test/loreserver.sh loreclient branch`. The `lore` CLI makes the branches ours are
//! compared with.

use lore_base::types::BranchPoint;
use lore_transport::BranchRecord;

use super::live_support::*;
use super::*;

/// A repository with a file on `main`.
fn one_file(what: &str) -> Live {
    let live = Live::new(what);
    live.write("a.txt", "a\n");
    live.save("base");
    live
}

fn new_branch(id: u8, name: &str, from: &Branch) -> NewBranch {
    NewBranch {
        id: [id; 16],
        name: name.to_owned(),
        from: from.clone(),
        person: "writer".to_owned(),
    }
}

async fn record(repository: &Repository, name: &str) -> BranchRecord {
    let reading = async {
        let remote = repository.remote_revisions().await.expect("remote");
        remote.branch_query(None, Some(name)).await.expect(name)
    };
    LORE_CONTEXT.scope(repository.context.clone(), Box::pin(reading)).await
}

/// The first number after which `history` names a revision, in order.
fn numbers(history: &str) -> Vec<String> {
    let numbers = history.lines().filter_map(|line| line.strip_prefix("Revision"));
    numbers.map(|rest| rest.trim_matches([' ', ':']).to_owned()).collect()
}

/// What loreserver holds for `new` once it is made.
fn made_record(new: &NewBranch) -> BranchRecord {
    BranchRecord {
        id: new.id.into(),
        name: new.name.clone(),
        category: String::new(),
        creator: new.person.clone(),
        created: 1,
        latest: new.from.head.into(),
        metadata: Hash::default(),
        deleted: false,
        stack: vec![BranchPoint {
            branch: new.from.id.into(),
            revision: new.from.head.into(),
        }],
        scope: None,
    }
}

fn topic() -> NewBranch {
    let from = Branch {
        id: [7; 16],
        head: [8; 32],
    };
    new_branch(1, "topic", &from)
}

#[tokio::test]
async fn a_branch_made_while_it_is_read_is_not_a_deleted_one() {
    let whole = made_record(&topic());
    let torn = BranchRecord {
        deleted: true,
        ..whole.clone()
    };
    let started = BranchRecord {
        latest: Hash::default(),
        ..torn.clone()
    };
    // The answers loreserver gives in turn, how many are read, and what the last one says.
    let cases = [
        (vec![torn.clone(), whole.clone()], 2, "made"),
        (vec![torn.clone(), torn], 2, "taken"),
        (vec![whole], 1, "made"),
        (vec![started], 1, "open"),
    ];
    for (answers, reads, said) in cases {
        let read = std::cell::Cell::new(0);
        let held = create::whole(|| {
            let answer = answers[read.replace(read.get() + 1)].clone();
            async { Ok(Some(answer)) }
        });
        let held = held.await.expect("an answer");
        assert_eq!(read.get(), reads, "{said}");
        let found = match topic().found(held, None) {
            Some(Ok(_)) => "made",
            Some(Err(CreateError::IdTaken)) => "taken",
            Some(Err(CreateError::Unanswered(_))) => "open",
            other => panic!("{other:?}"),
        };
        assert_eq!(found, said);
    }
}

#[test]
fn a_name_is_taken_by_another_id_alone() {
    let new = topic();
    let own = made_record(&new);
    let found = new.found(None, Some(own.clone()));
    assert!(matches!(&found, Some(Ok(made)) if made.id == new.id), "{found:?}");
    let other = BranchRecord {
        id: [2; 16].into(),
        ..own
    };
    let found = new.found(None, Some(other));
    assert!(matches!(found, Some(Err(CreateError::NameTaken))), "{found:?}");
    assert!(new.found(None, None).is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_branch_is_the_one_the_cli_makes() {
    let live = one_file("branch");
    // A branch off a branch, so the stack has two points.
    live.branch("main", "parent");
    live.write("parent.txt", "parent\n");
    live.save("parent");
    let writer = token("writer", WRITE, "*");
    live.lore_as(&writer, &["branch", "create", "by-cli"]);
    live.write("a.txt", "changed\n");
    live.lore(&["stage", "--scan", "."]);
    live.lore_as(&writer, &["commit", "changed"]);
    live.lore_as(&writer, &["push"]);

    let repository = live.open("writer", WRITE).await;
    let parent = repository.branch_head("parent").await.expect("parent");
    let new = new_branch(1, "ours", &parent);
    let made = repository.create_branch(&new).await.expect("create");
    assert_eq!((made.id, made.head), (new.id, parent.head));
    assert_eq!(repository.branch_head("ours").await.expect("head"), made);
    let change = change_on(made, vec![replace("a.txt", "changed\n")]);
    let built = repository.build_change(&change).await.expect("build");
    let landed = repository
        .push_change(&push_change_of(&change, &built))
        .await
        .expect("push");
    assert_eq!((landed.revision, landed.number), (built.revision, built.number));

    let (ours, theirs) = (record(&repository, "ours").await, record(&repository, "by-cli").await);
    assert_eq!(ours.stack.len(), 2);
    assert_eq!(
        (ours.stack, ours.category, ours.creator, ours.scope, ours.deleted),
        (
            theirs.stack,
            theirs.category,
            theirs.creator,
            theirs.scope,
            theirs.deleted
        )
    );
    assert_same(&repository, ours.latest.into(), theirs.latest.into(), &[]).await;

    // The CLI lists, describes, switches to and merges it as its own.
    let list = live.lore(&["branch", "list", "--remote"]);
    assert!(list.contains("ours") && list.contains("by-cli"), "{list}");
    live.switch("ours");
    let own = live.lore(&["history", "--only-branch"]);
    live.switch("by-cli");
    let cli = live.lore(&["history", "--only-branch"]);
    assert_eq!(numbers(&own).len(), 2, "{own}");
    assert_eq!(numbers(&own), numbers(&cli), "{own}\n{cli}");
    assert_eq!(own.matches("changed").count(), 1, "{own}");
    live.switch("ours");
    let text = std::fs::read(live.dir.join("a.txt")).expect("a.txt");
    assert_eq!(text, b"changed\n");
    live.write("a.txt", "changed twice\n");
    live.save("on top");
    live.switch("parent");
    live.lore(&["branch", "merge", "ours", "--message", "merged"]);
    live.lore(&["push"]);
    let text = std::fs::read(live.dir.join("a.txt")).expect("a.txt");
    assert_eq!(text, b"changed twice\n");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_branch_made_twice_is_one_and_a_taken_one_is_refused() {
    let live = one_file("branch-taken");
    let repository = live.open("writer", WRITE).await;
    let main = repository.branch_head("main").await.expect("main");
    let new = new_branch(1, "topic", &main);
    let made = repository.create_branch(&new).await.expect("create");
    assert_eq!(repository.create_branch(&new).await.expect("again"), made);

    let mut other = new.clone();
    other.id = [2; 16];
    let taken = repository.create_branch(&other).await;
    assert!(matches!(taken, Err(CreateError::NameTaken)), "{taken:?}");
    let mut renamed = new.clone();
    renamed.name = "other".to_owned();
    let mut somebody = new.clone();
    somebody.person = "somebody".to_owned();
    // The parent goes on, and the same call still finds its branch; one from the new head is another.
    let change = change_on(main.clone(), vec![add("b.txt", "b\n")]);
    let built = repository.build_change(&change).await.expect("build");
    repository
        .push_change(&push_change_of(&change, &built))
        .await
        .expect("push");
    assert_eq!(repository.create_branch(&new).await.expect("again"), made);
    let moved = new_branch(1, "topic", &repository.branch_head("main").await.expect("main"));
    for other in [renamed, somebody, moved] {
        let taken = repository.create_branch(&other).await;
        assert!(matches!(taken, Err(CreateError::IdTaken)), "{other:?}: {taken:?}");
    }

    // After a push the same call answers the head that is there now.
    let change = change_on(made.clone(), vec![replace("a.txt", "b\n")]);
    let built = repository.build_change(&change).await.expect("build");
    repository
        .push_change(&push_change_of(&change, &built))
        .await
        .expect("push");
    let again = repository.create_branch(&new).await.expect("again");
    assert_eq!((again.id, again.head), (made.id, built.revision));

    // A deleted branch is not brought back, and its name is free.
    live.lore(&["branch", "archive", "topic"]);
    let gone = repository.create_branch(&new).await;
    assert!(matches!(gone, Err(CreateError::IdTaken)), "{gone:?}");
    let gone = repository.branch(new.id).await;
    assert!(matches!(gone, Err(Error::NotFound(_))), "{gone:?}");
    repository.create_branch(&other).await.expect("the free name");

    // Two at once make one branch; the one that comes in between asks again.
    let second = live.open("writer", WRITE).await;
    for round in 10..40 {
        let new = new_branch(round, &format!("at-once-{round}"), &main);
        for made in <[_; 2]>::from(tokio::join!(repository.create_branch(&new), second.create_branch(&new))) {
            let made = match made {
                Err(CreateError::Unanswered(_)) => repository.create_branch(&new).await,
                made => made,
            };
            assert_eq!(made.expect("made").head, main.head);
        }
    }
    let (one, two) = (new_branch(4, "one-name", &main), new_branch(5, "one-name", &main));
    let answers = tokio::join!(repository.create_branch(&one), second.create_branch(&two));
    let held = repository.branch_head("one-name").await.expect("one of them").id;
    match answers {
        (Ok(made), Err(CreateError::NameTaken)) | (Err(CreateError::NameTaken), Ok(made)) => assert_eq!(made.id, held),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_branch_that_cannot_be_is_refused_by_name() {
    let live = one_file("branch-refused");
    let repository = live.open("writer", WRITE).await;
    let main = repository.branch_head("main").await.expect("main");
    for name in [String::new(), "n".repeat(1001), "a".repeat(32)] {
        let refused = repository.create_branch(&new_branch(1, &name, &main)).await;
        assert!(matches!(refused, Err(CreateError::Invalid(_))), "{name}: {refused:?}");
    }
    let refused = repository.create_branch(&new_branch(0, "zero", &main)).await;
    assert!(matches!(refused, Err(CreateError::Invalid(_))), "{refused:?}");
    let longest = new_branch(1, &"n".repeat(1000), &main);
    repository.create_branch(&longest).await.expect("the longest name");

    let empty = Branch {
        head: [0; 32],
        ..main.clone()
    };
    let absent = Branch {
        id: [9; 16],
        ..main.clone()
    };
    for from in [empty, absent] {
        let refused = repository.create_branch(&new_branch(2, "topic", &from)).await;
        assert!(matches!(refused, Err(CreateError::Start(_))), "{refused:?}");
    }
    let unknown = Branch {
        head: [9; 32],
        ..main.clone()
    };
    let refused = repository.create_branch(&new_branch(2, "topic", &unknown)).await;
    assert!(matches!(refused, Err(CreateError::Failed(_))), "{refused:?}");
    let reader = live.open("reader", "read").await;
    let refused = reader.create_branch(&new_branch(2, "topic", &main)).await;
    assert!(matches!(refused, Err(CreateError::NotAllowed(_))), "{refused:?}");
    let absent = repository.branch_head("topic").await;
    assert!(matches!(absent, Err(Error::NotFound(_))), "{absent:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_branch_takes_only_a_change_built_for_it() {
    let live = one_file("branch-push");
    let repository = live.open("writer", WRITE).await;
    let main = repository.branch_head("main").await.expect("main");
    let made = repository
        .create_branch(&new_branch(1, "topic", &main))
        .await
        .expect("create");
    let change = change_on(made.clone(), vec![replace("a.txt", "topic\n")]);
    let built = repository.build_change(&change).await.expect("build");
    let push = push_change_of(&change, &built);

    // Both branches stand at one head, so only the branch it was built for tells them apart.
    let on_main = Push {
        target_branch: main.id,
        ..push.clone()
    };
    let with_source = Push {
        source_branch: Some(main.id),
        ..push.clone()
    };
    for other in [&on_main, &with_source] {
        let refused = repository.push_change(other).await;
        assert!(
            matches!(refused, Err(PushError::NotSent(PushRefusal::NotAMerge(_)))),
            "{refused:?}"
        );
    }
    let refused = repository.push_merge(&push).await;
    assert!(
        matches!(refused, Err(PushError::NotSent(PushRefusal::NotAMerge(_)))),
        "{refused:?}"
    );
    let nowhere = Push {
        target_branch: [9; 16],
        ..push.clone()
    };
    let refused = repository.push_change(&nowhere).await;
    assert!(
        matches!(
            refused,
            Err(PushError::NotSent(PushRefusal::Failed(Error::NotFound(_))))
        ),
        "{refused:?}"
    );
    assert_eq!(repository.branch_head("main").await.expect("main"), main);
    assert_eq!(repository.branch_head("topic").await.expect("topic"), made);

    // A lock on the parent is not in the way, one on the branch itself is.
    let other = token("other", WRITE, "*");
    live.lore(&["sync"]);
    live.lore_as(&other, &["lock", "acquire", "--branch", "main", "a.txt"]);
    live.switch("topic");
    live.lore_as(&other, &["lock", "acquire", "--branch", "topic", "a.txt"]);
    match repository.push_change(&push).await {
        Err(PushError::NotSent(PushRefusal::Locked(locks))) => assert_eq!(
            locks,
            [Lock {
                path: "a.txt".to_owned(),
                owner: "other".to_owned(),
                branch: made.id
            }]
        ),
        other => panic!("{other:?}"),
    }
    live.lore_as(&other, &["lock", "release", "--branch", "topic", "a.txt"]);
    let landed = repository.push_change(&push).await.expect("push");
    assert_eq!(repository.push_change(&push).await.expect("push again"), landed);

    // Built on the head before.
    let late = change_on(made, vec![add("late.txt", "late\n")]);
    let late_built = repository.build_change(&late).await.expect("build");
    let late = push_change_of(&late, &late_built);
    let refused = repository.push_change(&late).await;
    assert!(
        matches!(refused, Err(PushError::NotSent(PushRefusal::Moved))),
        "{refused:?}"
    );
    let refused = repository.send_push_scoped(&late).await;
    assert!(
        matches!(refused, Err(PushError::Refused(PushRefusal::Moved))),
        "{refused:?}"
    );
    assert_eq!(
        repository.branch_head("topic").await.expect("topic").head,
        built.revision
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_branch_that_is_protected_takes_a_change_from_a_lead_alone() {
    let live = one_file("branch-protected");
    live.lore(&["branch", "protect", "main"]);
    let repository = live.open("writer", WRITE).await;
    let main = repository.branch_head("main").await.expect("main");
    let change = change_on(main.clone(), vec![replace("a.txt", "b\n")]);
    let built = repository.build_change(&change).await.expect("build");
    let push = push_change_of(&change, &built);
    let refused = repository.push_change(&push).await;
    assert!(
        matches!(refused, Err(PushError::Refused(PushRefusal::NotAllowed(_)))),
        "{refused:?}"
    );
    assert_eq!(repository.branch_head("main").await.expect("main"), main);

    // A new branch off it is not protected.
    let made = repository
        .create_branch(&new_branch(1, "topic", &main))
        .await
        .expect("create");
    let on_topic = change_on(made, vec![replace("a.txt", "b\n")]);
    let on_topic_built = repository.build_change(&on_topic).await.expect("build");
    let pushed = repository
        .push_change(&push_change_of(&on_topic, &on_topic_built))
        .await;
    pushed.expect("push to the new branch");

    let lead = live.open("lead", "read,write,push-protected").await;
    lead.push_change(&push).await.expect("push as the lead");
}
