//! Recipients review names in its events: the reviewer read check, mentions in comment and review
//! bodies, and the reviewers and draft flag `review.commented` reads under the row lock.

use super::*;
use crate::checks::{mentioned_handles, MAX_MENTIONS};

#[test]
fn a_mention_is_at_sign_after_whitespace_then_a_handle_ending_in_four_digits() {
    assert_eq!(mentioned_handles("@Bob#1234 look"), vec!["Bob#1234"]);
    assert_eq!(
        mentioned_handles("see\n@Ann#0001\t@Zoë#0042"),
        vec!["Ann#0001", "Zoë#0042"]
    );
    assert!(mentioned_handles("a@b#1234").is_empty(), "an @ inside a word");
    assert!(mentioned_handles("mail me@Bob#1234").is_empty());
    for punctuated in [
        "@Bob#1234,",
        "@Bob#1234.",
        "(@Bob#1234)",
        "\"@Bob#1234\"",
        "[@Bob#1234]:",
        "'@Bob#1234'?",
        "{@Bob#1234}!",
    ] {
        assert_eq!(mentioned_handles(punctuated), vec!["Bob#1234"], "{punctuated}");
    }
    for mid_word in [
        "x(@Bob#1234",
        "((@Bob#1234",
        "x\"@Bob#1234\"",
        "@Bob#1234,x",
        "@Bob#1234-",
    ] {
        assert!(mentioned_handles(mid_word).is_empty(), "{mid_word}");
    }
    for not_a_handle in [
        "@Bob#123",
        "@Bob#12345",
        "@#1234",
        "@Bob1234",
        "@Bob#12a4",
        "@Bob#123.",
        "@",
        "Bob#1234",
    ] {
        assert!(mentioned_handles(not_a_handle).is_empty(), "{not_a_handle}");
    }
    assert_eq!(
        mentioned_handles("@Bob#1234 @bob#1234 @BOB#1234 @Bob#1234"),
        vec!["Bob#1234"],
        "repeats count once"
    );
    let long = format!("@{}#1234", "n".repeat(MAX_HANDLE_BYTES - 4));
    assert!(mentioned_handles(&long).is_empty(), "over MAX_HANDLE_BYTES");
    let at_cap = format!("@{}#1234", "n".repeat(MAX_HANDLE_BYTES - 5));
    assert_eq!(mentioned_handles(&at_cap).len(), 1);
}

#[test]
fn only_the_first_max_mentions_distinct_handles_count() {
    let body: Vec<String> = (0..MAX_MENTIONS + 2).map(|i| format!("@P{i}#{i:04}")).collect();
    let body = format!("@P0#0000 {}", body.join(" "));
    let handles = mentioned_handles(&body);
    let expected: Vec<String> = (0..MAX_MENTIONS).map(|i| format!("P{i}#{i:04}")).collect();
    assert_eq!(handles, expected);
}

#[tokio::test]
async fn a_reviewer_who_cannot_read_the_repository_is_refused_like_an_unknown_handle() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, nox, zed) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&rex, &repository);
        // Read on another repository does not count.
        f.authz.grant_write(&nox, &lore_id());
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&nox, "Nox#0003");
        f.directory.insert(&zed, "Zed#0004");
        let create = |reviewers: Vec<&str>| {
            let f = f.clone();
            let (author, repository, target) = (author.clone(), repository.clone(), target.clone());
            let reviewers: Vec<String> = reviewers.into_iter().map(str::to_string).collect();
            async move {
                f.svc
                    .create(
                        Identity::user(&author),
                        repository,
                        lore_id(),
                        target,
                        "t".into(),
                        String::new(),
                        0,
                        Vec::new(),
                        reviewers,
                    )
                    .await
            }
        };
        assert_err(
            create(vec!["Rex#0002", "Nox#0003"]).await,
            Status::Invalid,
            UNKNOWN_REVIEWER,
            "a non-reader reviewer",
        );
        assert_eq!(rows_in(&p, &repository).await, 0);
        f.authz.unreachable_for(&zed);
        assert_err(
            create(vec!["Zed#0004"]).await,
            Status::Unavailable,
            "unreachable",
            "authz down for a reviewer",
        );
        assert_eq!(rows_in(&p, &repository).await, 0);

        f.authz.grant_global_read(&nox);
        f.authz.grant_action(&nox, None, lorehubapi::WRITE_ACTION);
        let mr = create(vec!["Rex#0002", "Nox#0003"])
            .await
            .expect("a global writer may review");
        let unreadable = set_list(&f, &author, &mr.id, &["Rex#0002", "Zed#0004"]).await;
        assert_err(
            unreadable,
            Status::Unavailable,
            "unreachable",
            "authz down for an added reviewer",
        );
        let gus = user();
        f.directory.insert(&gus, "Gus#0005");
        assert_err(
            set_list(&f, &author, &mr.id, &["Gus#0005"]).await,
            Status::Invalid,
            UNKNOWN_REVIEWER,
            "a non-reader added",
        );
        assert_eq!(
            events_of(&p, "review.updated", &mr.id).await.len(),
            0,
            "a refused set emits nothing"
        );
        f.authz.grant_write(&gus, &repository);
        let set = set_list(&f, &author, &mr.id, &["Gus#0005"]).await.unwrap();
        assert_eq!(ids(&set), vec![gus.clone()]);
    })
    .await;
}

#[tokio::test]
async fn commented_names_the_readable_mentions_the_reviewers_and_the_draft_flag() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max, nox) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&rex, &repository);
        for who in [&author, &rex, &max] {
            f.authz.grant_read(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        f.directory.insert(&nox, "Nox#0004");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;

        let body = "@Max#0003 please, cc @Nox#0004\n@Who#9999 @Rex#0002 @max#0003 @MAX#0003 a@Ann#0001";
        let comment = comment_on(&f, &rex, &mr.id, body, "").await.unwrap();
        let plain = comment_on(&f, &author, &mr.id, "No mention here.", "").await.unwrap();
        let events = events_of(&p, "review.commented", &mr.id).await;
        let mentioning = events
            .iter()
            .find(|e| e["comment_id"] == comment.id.as_str())
            .expect("the mention's event");
        assert_eq!(
            strings(&mentioning["mentioned_ids"]),
            vec![max.clone()],
            "unknown, non-reader, own and in-word handles left out"
        );
        assert_eq!(strings(&mentioning["reviewer_ids"]), vec![rex.clone()]);
        assert_eq!(mentioning["draft"], 0);
        let quiet = events
            .iter()
            .find(|e| e["comment_id"] == plain.id.as_str())
            .expect("the plain event");
        assert!(strings(&quiet["mentioned_ids"]).is_empty());

        *f.directory.handle_lookups_down.lock().unwrap() = true;
        comment_on(&f, &author, &mr.id, "Still no mention.", "")
            .await
            .expect("a body without a mention looks nobody up");
        let down = comment_on(&f, &author, &mr.id, "ping @Max#0003", "").await;
        assert_eq!(
            down.unwrap_err().status,
            Status::Unavailable,
            "a directory outage is no silent loss"
        );
        *f.directory.handle_lookups_down.lock().unwrap() = false;
        f.authz.unreachable_for(&max);
        let down = comment_on(&f, &author, &mr.id, "ping @Max#0003", "").await;
        assert_eq!(
            down.unwrap_err().status,
            Status::Unavailable,
            "an authz outage on a mention"
        );
        assert_eq!(comment_count(&p, &mr.id).await, 3, "a refused comment writes nothing");
        assert_eq!(events_of(&p, "review.commented", &mr.id).await.len(), 3);
    })
    .await;
}

#[tokio::test]
async fn two_handles_the_directory_folds_to_one_user_name_that_user_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, odos) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        for who in [&author, &odos] {
            f.authz.grant_read(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&odos, "ΟΔΟΣ#0006");
        let body = "@ΟΔΟΣ#0006 and @οδοσ#0006";
        assert_eq!(
            mentioned_handles(body),
            vec!["ΟΔΟΣ#0006", "οδοσ#0006"],
            "str::to_lowercase keeps the final sigma apart"
        );
        let mr = create_with(&f, &author, &repository, &target, 0, &[]).await;
        let comment = comment_on(&f, &author, &mr.id, body, "").await.unwrap();
        let events = events_of(&p, "review.commented", &mr.id).await;
        let mentioning = events
            .iter()
            .find(|e| e["comment_id"] == comment.id.as_str())
            .expect("the mention's event");
        assert_eq!(strings(&mentioning["mentioned_ids"]), vec![odos.clone()]);
    })
    .await;
}

#[tokio::test]
async fn a_comment_on_a_draft_says_draft_and_names_the_reviewers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &rex] {
            f.authz.grant_write(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &target, 1, &["Rex#0002"]).await;
        comment_on(&f, &author, &mr.id, "Not ready yet.", "").await.unwrap();
        let events = events_of(&p, "review.commented", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0]["draft"], 1,
            "the draft flag is read from the row, not hard-coded"
        );
        assert_eq!(strings(&events[0]["reviewer_ids"]), vec![rex.clone()]);
    })
    .await;
}

/// The reviewers and the draft flag come from the row-locked read inside the transaction: a ready
/// and a reviewer committed while the comment waits on the row lock are in its event, though the
/// unlocked read before it saw a draft with one reviewer.
#[tokio::test]
async fn commented_reads_the_reviewers_and_draft_under_the_row_lock() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&rex, &repository);
        for who in [&author, &rex, &max] {
            f.authz.grant_read(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        let mr = create_with(&f, &author, &repository, &target, 1, &["Rex#0002"]).await;

        let mut changing = p.begin().await.unwrap();
        let changer: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *changing)
            .await
            .unwrap();
        sqlx::query("UPDATE review.merge_requests SET draft = false WHERE id = $1::uuid")
            .bind(&mr.id)
            .execute(&mut *changing)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO review.reviewers (merge_request_id, user_id, handle, state, ord) \
             VALUES ($1::uuid, $2, 'Max#0003', 'requested', 1)",
        )
        .bind(&mr.id)
        .bind(&max)
        .execute(&mut *changing)
        .await
        .unwrap();

        let commenting = {
            let svc = f.svc.clone();
            let (id, who) = (mr.id.clone(), Identity::user(&author));
            tokio::spawn(async move {
                svc.comment(
                    who,
                    id,
                    "x".into(),
                    String::new(),
                    0,
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                )
                .await
            })
        };
        wait_blocked_by(&p, changer, &commenting, "the comment").await;
        changing.commit().await.unwrap();

        let comment = commenting.await.unwrap().unwrap();
        let events = events_of(&p, "review.commented", &mr.id).await;
        let event = events
            .iter()
            .find(|e| e["comment_id"] == comment.id.as_str())
            .expect("the comment's event");
        assert_eq!(event["draft"], 0);
        assert_eq!(strings(&event["reviewer_ids"]), vec![rex.clone(), max.clone()]);
    })
    .await;
}

#[tokio::test]
async fn reviewed_names_the_readable_mentions_of_the_review_body() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max, nox) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &rex, &max] {
            f.authz.grant_write(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        f.directory.insert(&nox, "Nox#0004");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;

        f.svc
            .review(
                Identity::user(&max),
                mr.id.clone(),
                "request_changes".into(),
                "@Ann#0001 @Rex#0002 @Nox#0004 @Max#0003 fix".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        f.svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                "approve".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        let events = events_of(&p, "review.reviewed", &mr.id).await;
        let with_body = events
            .iter()
            .find(|e| e["actor_id"] == max.as_str())
            .expect("the body's event");
        assert_eq!(strings(&with_body["mentioned_ids"]), vec![author.clone(), rex.clone()]);
        let plain = events
            .iter()
            .find(|e| e["actor_id"] == rex.as_str())
            .expect("the approval's event");
        assert!(strings(&plain["mentioned_ids"]).is_empty());

        *f.directory.handle_lookups_down.lock().unwrap() = true;
        let down = f
            .svc
            .review(
                Identity::user(&rex),
                mr.id.clone(),
                "approve".into(),
                "@Ann#0001".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_eq!(down.unwrap_err().status, Status::Unavailable);
        assert_eq!(events_of(&p, "review.reviewed", &mr.id).await.len(), 2);
    })
    .await;
}
