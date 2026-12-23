use opinionsapi::{
    ReviewDraft, SentState, SentVersion, MAX_REVIEW_CHANGES_PER_DAY, MAX_REVIEW_SIGNATURE_BYTES, MAX_REVIEW_TEXT_CHARS,
};
use opsapi::{Error, Identity, Status};
use testdb::test_pool;

use crate::test_support::{draft, drop_database, kit, own_database};
use crate::tests::{forget, uuid};

#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_replaces_the_unpublished_one_and_takes_a_number_never_used() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;

    let first = k.save(&user, &product, draft(1)).await.unwrap();
    assert_eq!((first.state, first.content.version), (SentState::Waiting, 1));
    let mine = k.mine(&user, &product).await.unwrap();
    assert_eq!((mine.sent, mine.published, mine.verified), (Some(first), None, true));

    let second = k.save(&user, &product, draft(2)).await.unwrap();
    assert_eq!((second.content.version, second.content.stars), (2, 2));
    let mine = k.mine(&user, &product).await.unwrap();
    assert_eq!((mine.sent, mine.published), (Some(second.clone()), None));

    k.publish(&user).await;
    let third = k.save(&user, &product, draft(3)).await.unwrap();
    let mine = k.mine(&user, &product).await.unwrap();
    assert_eq!(
        mine.published,
        Some(second.content.clone()),
        "the accepted version stays"
    );
    assert_eq!(mine.sent, Some(third.clone()));
    assert_eq!(third.content.version, 3);

    k.execute(
        "UPDATE opinions.review_versions SET state = 'rejected', reason = 'r', decided_at = now() \
          WHERE review_id = $1 AND state = 'waiting'",
        &k.review_id(&user).await,
    )
    .await;
    let fourth = k.save(&user, &product, draft(4)).await.unwrap();
    assert_eq!(fourth.content.version, 4);
    let mine = k.mine(&user, &product).await.unwrap();
    assert_eq!((mine.published, mine.sent), (Some(second.content), Some(fourth)));

    let old = k.review_id(&user).await;
    k.delete(&user, &product).await;
    assert_eq!(k.mine(&user, &product).await, None);
    k.save(&user, &product, draft(5)).await.unwrap();
    assert_ne!(k.review_id(&user).await, old, "a review written again is another one");
    assert_eq!(k.changes(&user).await, 5, "deleting gives no change back");
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_sends_at_one_moment_leave_one_review_with_the_later_version() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let mut sent: Vec<SentVersion> = k
        .two_at_once(&user, &product)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    sent.sort_by_key(|s| s.content.version);
    assert_eq!([sent[0].content.version, sent[1].content.version], [1, 2]);
    assert_eq!(k.mine(&user, &product).await.unwrap().sent.as_ref(), sent.last());
    assert_eq!(k.changes(&user).await, 2);
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_sends_ten_changes_a_day_over_all_products() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let other = uuid(&pool).await;
    k.store.received.lock().unwrap().push((user.clone(), other.clone()));
    for n in 1..MAX_REVIEW_CHANGES_PER_DAY {
        let to = if n % 2 == 0 { &product } else { &other };
        k.save(&user, to, draft(1)).await.unwrap();
    }
    let answers = k.two_at_once(&user, &product).await;
    let refused: Vec<&Error> = answers.iter().filter_map(|a| a.as_ref().err()).collect();
    assert_eq!(refused.len(), 1, "{answers:?}");
    assert_eq!(refused[0].status, Status::Conflict);

    let before = k.mine(&user, &product).await;
    assert_eq!(
        k.save(&user, &product, draft(5)).await.unwrap_err().status,
        Status::Conflict
    );
    assert_eq!(
        k.mine(&user, &product).await,
        before,
        "a refused change changes nothing"
    );
    k.delete(&user, &product).await;
    assert_eq!(k.mine(&user, &product).await, None, "deleting is never refused");
    assert_eq!(
        k.save(&user, &product, draft(5)).await.unwrap_err().status,
        Status::Conflict
    );

    k.execute(
        "UPDATE opinions.daily_changes SET day = day - 1 WHERE user_id = $1",
        &user,
    )
    .await;
    k.save(&user, &product, draft(5)).await.unwrap();
    assert_eq!(k.changes(&user).await, 1);
    k.execute(
        "UPDATE opinions.daily_changes SET day = day + 1, changes = 10 WHERE user_id = $1",
        &user,
    )
    .await;
    let late = k.save(&user, &product, draft(5)).await;
    assert_eq!(
        late.unwrap_err().status,
        Status::Conflict,
        "an older day never resets a newer one"
    );
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_not_received_an_unknown_and_a_malformed_one_answer_the_same() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (_, product) = k.buyer().await;
    let stranger = uuid(&pool).await;
    let mut answers = Vec::new();
    for id in [product, uuid(&pool).await, "not-an-id".to_string(), String::new()] {
        answers.push(k.save(&stranger, &id, draft(5)).await.unwrap_err());
        k.delete(&stranger, &id).await;
    }
    for e in &answers {
        assert_eq!((e.status, &e.msg), (Status::Forbidden, &answers[0].msg));
    }
    assert!(!k.has_review(&stranger).await);
    assert_eq!(k.changes(&stranger).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_is_away_or_too_old_is_an_error_to_try_again() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    for status in [
        Status::Unavailable,
        Status::NotFound,
        Status::Internal,
        Status::Forbidden,
    ] {
        *k.store.fails.lock().unwrap() = Some(status);
        let e = k.save(&user, &product, draft(5)).await.unwrap_err();
        assert_eq!(e.status, Status::Unavailable, "{status:?}");
        assert!(!e.msg.contains("scripted"), "{}", e.msg);
    }
    assert!(!k.has_review(&user).await);
    assert_eq!(k.changes(&user).await, 0);
    *k.store.fails.lock().unwrap() = None;
    k.save(&user, &product, draft(5)).await.unwrap();
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_save_asks_for_a_new_check_of_the_purchase() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    k.save(&user, &product, draft(5)).await.unwrap();
    let (first, attempts) = k.check(&user).await;
    assert_eq!(attempts, 0);
    k.execute(
        "UPDATE opinions.review_checks SET attempts = 4, last_error = 'e', next_attempt_at = now() + interval '1 day' \
          WHERE review_id = $1",
        &k.review_id(&user).await,
    )
    .await;
    k.save(&user, &product, draft(4)).await.unwrap();
    let (second, attempts) = k.check(&user).await;
    assert_ne!(
        first, second,
        "a worker that asked before the edit does not close the check"
    );
    assert_eq!(attempts, 0);
    let due: bool = sqlx::query_scalar(
        "SELECT next_attempt_at <= now() AND last_error IS NULL FROM opinions.review_checks WHERE review_id = $1",
    )
    .bind(k.review_id(&user).await)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(due);
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_deleted_at_the_moment_of_sending_stores_nothing() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let mut purge = pool.begin().await.unwrap();
    for sql in [
        "SELECT opinions.lock_user($1)",
        "INSERT INTO opinions.purged_users (user_id) VALUES ($1)",
    ] {
        sqlx::query(sql).bind(&user).execute(&mut *purge).await.unwrap();
    }
    let (author, who, id) = (k.author.clone(), Identity::user(user.clone()), product.clone());
    let racer = tokio::spawn(async move { author.save_review(who, id, draft(5)).await });
    k.wait_parked(&user, 1, || racer.is_finished()).await;
    purge.commit().await.unwrap();
    assert_eq!(racer.await.unwrap().unwrap_err().status, Status::Forbidden);
    assert!(!k.has_review(&user).await);
    assert_eq!(k.changes(&user).await, 0);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_published_review_takes_its_stars_out_of_the_totals() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (ann, product) = k.buyer().await;
    let (bob, eve) = (uuid(&pool).await, uuid(&pool).await);
    for (user, stars) in [(&ann, 5), (&bob, 5), (&eve, 2)] {
        k.store.received.lock().unwrap().push((user.clone(), product.clone()));
        k.save(user, &product, draft(stars)).await.unwrap();
        k.publish(user).await;
    }
    k.execute(
        "UPDATE opinions.reviews SET hidden_at = now(), hidden_reason = 'spam' WHERE user_id = $1",
        &eve,
    )
    .await;
    k.execute("SELECT opinions.recount_product($1)", &product).await;
    assert_eq!(k.totals(&product).await, Some(([0, 0, 0, 0, 2], 1)));

    k.save(&ann, &product, draft(1)).await.unwrap();
    assert_eq!(k.totals(&product).await, Some(([0, 0, 0, 0, 2], 1)), "an edit waits");
    k.delete(&ann, &product).await;
    assert_eq!(k.totals(&product).await, Some(([0, 0, 0, 0, 1], 2)));
    k.delete(&ann, &product).await;
    k.delete(&eve, &product).await;
    assert_eq!(
        k.totals(&product).await,
        Some(([0, 0, 0, 0, 1], 2)),
        "a review that is gone, or was hidden, changes nothing"
    );
    k.save(&ann, &product, draft(3)).await.unwrap();
    k.delete(&ann, &product).await;
    assert_eq!(k.totals(&product).await, Some(([0, 0, 0, 0, 1], 2)), "it only waited");
    k.delete(&bob, &product).await;
    assert_eq!(k.totals(&product).await, Some(([0; 5], 3)), "the row stays at zero");

    k.forget_product(&product).await;
    for user in [ann, bob, eve] {
        forget(&pool, &user).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_review_is_refused_and_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    type Spoil = fn(&mut ReviewDraft);
    let cases: [(&str, Spoil); 20] = [
        ("stars", |r| r.stars = 0),
        ("stars", |r| r.stars = 6),
        ("stars", |r| r.stars = i64::MAX),
        ("language", |r| r.language = "de".into()),
        ("language", |r| r.language = String::new()),
        ("text", |r| r.text = "ą".repeat(MAX_REVIEW_TEXT_CHARS + 1)),
        ("text", |r| r.text = "a\0b".into()),
        ("text", |r| r.text = "a\u{202e}b".into()),
        ("text", |r| r.text = "a\u{200b}b".into()),
        ("text", |r| r.text = "a\u{200d}b".into()),
        ("text", |r| r.text = "👩\u{200d}".into()),
        ("signature", |r| r.signature = "\u{200d}🍳".into()),
        ("text", |r| r.text = "tańszy na example.com".into()),
        ("text", |r| r.text = "tańszy na example\u{fe0f}.сom".into()),
        ("signature", |r| r.signature = "  ".into()),
        ("signature", |r| {
            r.signature = "a".repeat(MAX_REVIEW_SIGNATURE_BYTES + 1)
        }),
        ("signature", |r| r.signature = "An\nn".into()),
        ("signature", |r| r.signature = "\u{202e}nnA".into()),
        ("signature", |r| r.signature = "example.com".into()),
        ("signature", |r| r.signature = "\u{200b}".into()),
    ];
    for (i, (field, spoil)) in cases.into_iter().enumerate() {
        let mut bad = draft(5);
        spoil(&mut bad);
        let e = k.save(&user, &product, bad).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "case {i}");
        assert!(e.msg.starts_with(field), "case {i}: {}", e.msg);
    }
    let nobody = k.author.save_review(Identity::none(), product.clone(), draft(5)).await;
    assert_eq!(nobody.unwrap_err().status, Status::Invalid);
    let nobody = k.author.delete_review(Identity::none(), product.clone()).await;
    assert_eq!(nobody.unwrap_err().status, Status::Invalid);
    assert!(!k.has_review(&user).await);
    assert_eq!(k.changes(&user).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_uppercase_product_id_is_the_same_product() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let user = uuid(&pool).await;
    let product = "abcdef00-0000-4000-8000-00000000000a";
    let upper = product.to_uppercase();
    k.store.received.lock().unwrap().push((user.clone(), product.into()));
    let sent = k.save(&user, &upper, draft(5)).await.unwrap();
    assert_eq!(k.mine(&user, product).await.unwrap().sent, Some(sent));
    assert_eq!(k.mine(&user, &upper).await.unwrap().product_id, product);
    k.delete(&user, &upper).await;
    assert!(!k.has_review(&user).await);
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_is_trimmed_and_may_have_no_text() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let longest = "😀".repeat(MAX_REVIEW_TEXT_CHARS);
    for (text, want) in [
        ("", ""),
        (" \n ", ""),
        ("  Jack 3.5mm,\r\n\tnp. taki \n", "Jack 3.5mm,\n\tnp. taki"),
        (longest.as_str(), longest.as_str()),
        ("Super 👩\u{200d}🍳", "Super 👩\u{200d}🍳"),
        ("Nie wiem 🤷\u{200d}♂\u{fe0f}", "Nie wiem 🤷\u{200d}♂\u{fe0f}"),
        ("❤\u{fe0f}\u{200d}🔥 👩🏽\u{200d}🚀", "❤\u{fe0f}\u{200d}🔥 👩🏽\u{200d}🚀"),
    ] {
        let review = ReviewDraft {
            text: text.into(),
            signature: " Ann B. ".into(),
            ..draft(4)
        };
        let sent = k.save(&user, &product, review).await.unwrap();
        assert_eq!(
            (sent.content.text.as_str(), sent.content.signature.as_str()),
            (want, "Ann B.")
        );
        assert_eq!(k.mine(&user, &product).await.unwrap().sent, Some(sent));
    }
    forget(&pool, &user).await;
}
