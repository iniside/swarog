//! The commit read (`commits.rs`) against the local Postgres: rows written by a delivered push, as the
//! bus delivers it, then read through `Items::commits`.

use std::sync::Arc;

use bus::{AnyTx, Delivery};
use lorehubevents::PushedRevision;
use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{CommitPage, Item, Items};

use crate::commit_links::on_branch_pushed;
use crate::commits::{MALFORMED_PUSHED_BY, MALFORMED_REPOSITORY_FILTER, NOT_AN_ITEM_FILTER, NOT_A_TASK_KEY};
use crate::query::{encode_cursor, FOREIGN_CURSOR};
use crate::service::{MALFORMED_CURSOR, REGISTRATION_PENDING, UNKNOWN_PROJECT};
use crate::test_support::{assert_refused, fixture, new_item, who, FakeAuthz, Fixture, ALICE, BOB, CAROL};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER_REPO: &str = "fedcba9876543210fedcba9876543210";
const BRANCH: &str = "11111111111111111111111111111111";
const SIG1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SIG2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SIG3: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SIG4: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SIG5: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const THIRD_REPO: &str = "00112233445566778899aabbccddeeff";

const SIGNED: &str = "feat(tracker): a marmot (some-plan step 4a)\n\nBody that names SWG-2.\n\nTask: SWG-1\nAgent: core-implementer\nKind: review-fix\nCo-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>\nClaude-Session: https://claude.ai/code/session_x";
const PLAIN: &str = "chore: a plain one\n\nModel: other-model\nAgent: test-author";
const TASKED: &str = "fix(tracker): the second (some-plan step 5)\n\nTask: SWG-2\nModel: other-model";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn read_rev(signature: &str, message: &str) -> PushedRevision {
    PushedRevision {
        signature: signature.into(),
        message: message.into(),
        committed_at: Some(1_700_000_000_123_456),
        committed_by: Some("lore-committer".into()),
        created_by: Some("lore-creator".into()),
        metadata_read: true,
    }
}

/// The filters and page of one `Items::commits` call; empty is no filter.
#[derive(Default)]
struct Q {
    pushed_by: &'static str,
    model: &'static str,
    agent_type: &'static str,
    kind: &'static str,
    task: &'static str,
    item: &'static str,
    repository: &'static str,
    cursor: String,
    limit: i64,
}

async fn commits(f: &Fixture, user: &str, project: &str, q: Q) -> Result<CommitPage, Error> {
    let items: &dyn Items = &f.projects;
    items
        .commits(
            who(user),
            project.into(),
            q.pushed_by.into(),
            q.model.into(),
            q.agent_type.into(),
            q.kind.into(),
            q.task.into(),
            q.item.into(),
            q.repository.into(),
            String::new(),
            q.cursor,
            q.limit,
        )
        .await
}

/// The signatures of a page, in order.
fn sigs(page: &CommitPage) -> Vec<&str> {
    page.commits.iter().map(|c| c.signature.as_str()).collect()
}

/// Project SWG of ALICE linked to REPO with items SWG-1 and SWG-2, and three commits pushed by ALICE:
/// SIG1 (`SIGNED`), SIG2 (`PLAIN`, then moved to OTHER_REPO) and SIG3 (`TASKED`, then pushed_by BOB),
/// all of one push listing SIG3 (the head) first, so SIG3 is newest.
async fn setup(f: &Fixture) -> (String, Vec<Item>) {
    let (id, items) = project_with_items(f, "SWG", REPO).await;
    push(
        REPO,
        vec![read_rev(SIG3, TASKED), read_rev(SIG2, PLAIN), read_rev(SIG1, SIGNED)],
    )
    .await;
    let pool = pool().await;
    sqlx::query("UPDATE tracker.commits SET repository = $2 WHERE signature = $1")
        .bind(SIG2)
        .bind(OTHER_REPO)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tracker.commits SET pushed_by = $2::uuid WHERE signature = $1")
        .bind(SIG3)
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    (id, items)
}

/// Project `key` of ALICE linked to `repository`, with items `<key>-1` and `<key>-2`.
async fn project_with_items(f: &Fixture, key: &str, repository: &str) -> (String, Vec<Item>) {
    let id = f.create(ALICE, key, false).await.unwrap().id;
    let pool = pool().await;
    sqlx::query("UPDATE tracker.projects SET repository = $1 WHERE id = $2::uuid")
        .bind(repository)
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let mut items = Vec::new();
    for i in 0..2 {
        let mut new = new_item(&id, &format!("{key} commit read marmot {i}"));
        new.distinct_because = "a test item".into();
        items.push(f.create_item(ALICE, new).await.unwrap());
    }
    (id, items)
}

/// Delivers one push of ALICE to `repository` carrying `revisions`, the head first, as the bus does.
async fn push(repository: &str, revisions: Vec<PushedRevision>) {
    let pool = pool().await;
    let event = lorehubevents::BranchPushed {
        repository: repository.into(),
        branch: BRANCH.into(),
        branch_name: "main".into(),
        previous_head: "d".repeat(64),
        head: revisions[0].signature.clone(),
        pushed_by: Some(ALICE.into()),
        revision_number: None,
        first_push: false,
        revisions,
        revisions_truncated: false,
        on_default_branch: true,
    };
    let mut tx = pool.begin().await.unwrap();
    on_branch_pushed(
        Arc::new(FakeAuthz::default()),
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        event,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn commits_answers_every_column_newest_first() {
    let f = fixture().await;
    let (id, items) = setup(&f).await;
    let page = commits(&f, ALICE, &id, Q::default()).await.unwrap();
    assert_eq!(sigs(&page), [SIG3, SIG2, SIG1]);
    assert!(page.next.is_empty());
    let c = &page.commits[2];
    assert_eq!(c.repository, REPO);
    assert_eq!(c.branch.as_deref(), Some(BRANCH));
    assert_eq!(c.pushed_by.as_deref(), Some(ALICE));
    assert_eq!(c.committed_by.as_deref(), Some("lore-committer"));
    assert_eq!(c.created_by.as_deref(), Some("lore-creator"));
    assert_eq!(c.committed_at.as_deref(), Some("2023-11-14T22:13:20.123456Z"));
    assert_eq!(
        c.subject.as_deref(),
        Some("feat(tracker): a marmot (some-plan step 4a)")
    );
    assert_eq!(c.model.as_deref(), Some("Claude Opus 5.5"));
    assert_eq!(c.agent_type.as_deref(), Some("core-implementer"));
    assert_eq!(c.session.as_deref(), Some("https://claude.ai/code/session_x"));
    assert_eq!(c.kind.as_deref(), Some("review-fix"));
    assert_eq!(c.task_key.as_deref(), Some("SWG-1"));
    assert_eq!(c.task_item.as_deref(), Some(items[0].id.as_str()));
    assert_eq!((c.plan.as_deref(), c.step.as_deref()), (Some("some-plan"), Some("4a")));
    assert_eq!(c.trailers[0], ("Task".to_string(), "SWG-1".to_string()));
    assert_eq!(c.trailers.len(), 5);
    assert!(c.metadata_read);
    assert!(
        c.seen_at.ends_with('Z') && c.seen_at.len() == "2026-01-01T00:00:01.000000Z".len(),
        "{}",
        c.seen_at
    );
    let by_key = commits(&f, ALICE, "SWG", Q::default()).await.unwrap();
    assert_eq!(by_key, page, "the project's key reads as its id");
}

#[tokio::test]
async fn each_filter_keeps_only_the_commits_it_names() {
    let f = fixture().await;
    let (id, _) = setup(&f).await;
    let cases: Vec<(Q, Vec<&str>)> = vec![
        (
            Q {
                pushed_by: BOB,
                ..Q::default()
            },
            vec![SIG3],
        ),
        (
            Q {
                pushed_by: ALICE,
                ..Q::default()
            },
            vec![SIG2, SIG1],
        ),
        (
            Q {
                model: "other-model",
                ..Q::default()
            },
            vec![SIG3, SIG2],
        ),
        (
            Q {
                agent_type: "test-author",
                ..Q::default()
            },
            vec![SIG2],
        ),
        (
            Q {
                kind: "review-fix",
                ..Q::default()
            },
            vec![SIG1],
        ),
        (
            Q {
                task: "SWG-1",
                ..Q::default()
            },
            vec![SIG1],
        ),
        (
            Q {
                task: "SWG-2",
                ..Q::default()
            },
            vec![SIG3],
        ),
        (
            Q {
                task: "SWG-9",
                ..Q::default()
            },
            vec![],
        ),
        (
            Q {
                task: "OTH-1",
                ..Q::default()
            },
            vec![],
        ),
        (
            Q {
                item: "OTH-2",
                ..Q::default()
            },
            vec![],
        ),
        (
            Q {
                repository: OTHER_REPO,
                ..Q::default()
            },
            vec![SIG2],
        ),
        (
            Q {
                repository: REPO,
                model: "other-model",
                ..Q::default()
            },
            vec![SIG3],
        ),
    ];
    for (i, (q, want)) in cases.into_iter().enumerate() {
        assert_eq!(sigs(&commits(&f, ALICE, &id, q).await.unwrap()), want, "case {i}");
    }
}

#[tokio::test]
async fn the_item_filter_answers_the_commits_naming_that_item_in_its_own_project() {
    let f = fixture().await;
    let (id, _) = setup(&f).await;
    // A second project of ALICE whose items have the same numbers, with commits naming them.
    let (other, _) = project_with_items(&f, "OTH", THIRD_REPO).await;
    push(
        THIRD_REPO,
        vec![
            read_rev(SIG5, "fix: other two\n\nNames OTH-2."),
            read_rev(SIG4, "feat: other one\n\nNames OTH-1."),
        ],
    )
    .await;
    // SIG1 names SWG-1 (its Task:) and SWG-2 (its body), SIG3 names SWG-2, SIG2 names none; SIG2 lives
    // in OTHER_REPO but links as REPO:SIG2, so it is no item's.
    let cases: [(&str, &str, &[&str]); 6] = [
        (&id, "SWG-1", &[SIG1]),
        (&id, "SWG-2", &[SIG3, SIG1]),
        (&id, "OTH-1", &[]),
        (&other, "OTH-1", &[SIG4]),
        (&other, "OTH-2", &[SIG5]),
        (&other, "SWG-1", &[]),
    ];
    for (project, key, want) in cases {
        let page = commits(
            &f,
            ALICE,
            project,
            Q {
                item: key,
                ..Q::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(sigs(&page), want, "{key} in {project}");
    }
}

#[tokio::test]
async fn commits_pages_newest_first_and_refuses_a_foreign_or_malformed_cursor() {
    let f = fixture().await;
    let (id, _) = setup(&f).await;
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = commits(
            &f,
            ALICE,
            &id,
            Q {
                cursor: cursor.clone(),
                limit: 1,
                ..Q::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(page.commits.len(), 1);
        seen.push(page.commits[0].signature.clone());
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    assert_eq!(seen, [SIG3, SIG2, SIG1]);
    let two = commits(
        &f,
        ALICE,
        &id,
        Q {
            limit: 2,
            ..Q::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(sigs(&two), [SIG3, SIG2]);
    let rest = commits(
        &f,
        ALICE,
        &id,
        Q {
            cursor: two.next.clone(),
            limit: 2,
            ..Q::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(sigs(&rest), [SIG1]);
    assert!(rest.next.is_empty());

    let foreign = encode_cursor(&format!("00000000-0000-4000-8000-000000000999|{REPO}|{SIG1}"), 1);
    assert_refused(
        commits(
            &f,
            ALICE,
            &id,
            Q {
                cursor: foreign,
                ..Q::default()
            },
        )
        .await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
    let malformed = encode_cursor(&id, 0);
    assert_refused(
        commits(
            &f,
            ALICE,
            &id,
            Q {
                cursor: malformed,
                ..Q::default()
            },
        )
        .await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(
        commits(
            &f,
            ALICE,
            &id,
            Q {
                limit: -1,
                ..Q::default()
            },
        )
        .await,
        Status::Invalid,
        "limit: negative",
    );
}

#[tokio::test]
async fn a_project_the_caller_cannot_read_is_not_found() {
    let f = fixture().await;
    let (id, _) = setup(&f).await;
    for project in [
        id.as_str(),
        "SWG",
        "NOPE",
        "not-a-project",
        "00000000-0000-4000-8000-000000000999",
    ] {
        assert_refused(
            commits(&f, CAROL, project, Q::default()).await,
            Status::NotFound,
            UNKNOWN_PROJECT,
        );
    }
    assert_refused(
        commits(&f, ALICE, "NOPE", Q::default()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn a_malformed_or_over_cap_filter_is_invalid_before_the_project_is_read() {
    let f = fixture().await;
    // CAROL reads nothing, so each answer below comes before the project read.
    let long = Box::leak("a".repeat(257).into_boxed_str());
    let cases: Vec<(Q, &str)> = vec![
        (
            Q {
                pushed_by: "bob",
                ..Q::default()
            },
            MALFORMED_PUSHED_BY,
        ),
        (
            Q {
                repository: "ABC",
                ..Q::default()
            },
            MALFORMED_REPOSITORY_FILTER,
        ),
        (
            Q {
                task: "SWG1",
                ..Q::default()
            },
            NOT_A_TASK_KEY,
        ),
        (
            Q {
                item: "swg-1",
                ..Q::default()
            },
            NOT_AN_ITEM_FILTER,
        ),
        (
            Q {
                model: &long[..65],
                ..Q::default()
            },
            "model: at most 64 bytes",
        ),
        (
            Q {
                agent_type: long,
                ..Q::default()
            },
            "agent_type: at most 256 bytes",
        ),
        (
            Q {
                kind: long,
                ..Q::default()
            },
            "kind: at most 256 bytes",
        ),
    ];
    for (q, msg) in cases {
        assert_refused(commits(&f, CAROL, "SWG", q).await, Status::Invalid, msg);
    }
}

#[tokio::test]
async fn one_push_pages_in_its_own_order_and_a_later_push_comes_first() {
    let f = fixture().await;
    let (id, _) = project_with_items(&f, "SWG", REPO).await;
    // One push of three revisions, the head first: every row has the same seen_at.
    push(
        REPO,
        vec![read_rev(SIG3, PLAIN), read_rev(SIG1, PLAIN), read_rev(SIG2, PLAIN)],
    )
    .await;
    // A later push repeats SIG3, which keeps its place.
    push(
        REPO,
        vec![read_rev(SIG5, PLAIN), read_rev(SIG4, PLAIN), read_rev(SIG3, PLAIN)],
    )
    .await;
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = commits(
            &f,
            ALICE,
            &id,
            Q {
                cursor: cursor.clone(),
                limit: 1,
                ..Q::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(page.commits.len(), 1);
        seen.push(page.commits[0].signature.clone());
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    assert_eq!(seen, [SIG5, SIG4, SIG3, SIG1, SIG2], "newest first, each row once");
}

#[tokio::test]
async fn a_project_whose_registration_is_pending_is_unavailable() {
    let f = fixture().await;
    let (id, _) = setup(&f).await;
    sqlx::query("UPDATE tracker.projects SET granted = false WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool().await)
        .await
        .unwrap();
    assert_refused(
        commits(&f, ALICE, &id, Q::default()).await,
        Status::Unavailable,
        REGISTRATION_PENDING,
    );
}

#[tokio::test]
async fn commits_hydrates_pushed_by_handle_including_none_and_deleted_users() {
    let f = fixture().await;
    let (id, _) = setup(&f).await;
    let pool = pool().await;
    let missing_user = "00000000-0000-4000-8000-000000000999";
    // SIG3 -> BOB, SIG2 -> NULL pushed_by, SIG1 -> missing_user.
    sqlx::query("UPDATE tracker.commits SET pushed_by = NULL WHERE signature = $1")
        .bind(SIG2)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tracker.commits SET pushed_by = $2::uuid WHERE signature = $1")
        .bind(SIG1)
        .bind(missing_user)
        .execute(&pool)
        .await
        .unwrap();

    let page = commits(&f, ALICE, &id, Q::default()).await.unwrap();
    assert_eq!(sigs(&page), [SIG3, SIG2, SIG1]);
    assert_eq!(page.commits[0].pushed_by_handle, "Bob#0002");
    assert_eq!(page.commits[1].pushed_by_handle, "");
    assert_eq!(page.commits[2].pushed_by_handle, crate::members::UNKNOWN_USER_NAME);
}
