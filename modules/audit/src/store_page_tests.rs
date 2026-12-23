//! The pages of the audit log readers: the keyset pager, each filter, the total and the actor options.

use super::*;

fn filter<'a>(topic: Option<&'a str>, actor: Option<&'a str>, search: &'a str) -> LogFilter<'a> {
    LogFilter {
        topic,
        actor,
        search: Some(search),
    }
}

/// The pager walks every matching row exactly once, newest first, `id` breaking a tie on
/// `at`, and the last page has no `next`.
#[tokio::test(flavor = "multi_thread")]
async fn keyset_pager_walks_every_row_once() {
    let Some(pool) = test_pool().await else { return };
    let m = marker(&pool).await;
    let actor = format!("op-{m}");
    let payload = admin(&actor, "a", &m, "d");
    let mut ids = Vec::new();
    for age in [240.0, 180.0, 120.0, 120.0, 60.0] {
        ids.push(insert(&pool, "admin.action", &payload, age).await);
    }
    // Two rows share one `at`, so only `id` orders them.
    sqlx::query("UPDATE audit.log SET at = (SELECT at FROM audit.log WHERE id = $1) WHERE id = $2")
        .bind(ids[2])
        .bind(ids[3])
        .execute(&pool)
        .await
        .unwrap();
    let store = Store::new(pool.clone());
    let f = filter(None, Some(actor.as_str()), &m);
    let mut walked = Vec::new();
    let mut sizes = Vec::new();
    let mut after = None;
    loop {
        let page = store.log_page(&f, after, 2).await.unwrap();
        sizes.push(page.rows.len());
        walked.extend(page.rows.iter().map(|r| r.id));
        match page.next {
            Some(next) => {
                assert_eq!(Some(next), page.rows.last().map(LogRow::cursor));
                after = Some(next);
            }
            None => break,
        }
        assert!(sizes.len() < 10, "pager does not terminate");
    }
    let total = store.log_total(&f).await.unwrap();
    let full = store.log_page(&f, None, PAGE_SIZE).await.unwrap();
    delete(&pool, &ids).await;

    assert_eq!(walked, vec![ids[4], ids[3], ids[2], ids[1], ids[0]]);
    assert_eq!(sizes, vec![2, 2, 1]);
    assert_eq!(total, 5);
    assert_eq!(full.rows.len(), 5);
    assert_eq!(full.next, None);
}

/// Topic, actor (an operator login or `system`) and search (target or detail, case
/// insensitive, `%`/`_` literal) each narrow the page, alone and together, and the
/// total counts exactly what the filters match.
#[tokio::test(flavor = "multi_thread")]
async fn filters_narrow_the_page_and_the_total() {
    let Some(pool) = test_pool().await else { return };
    let m = marker(&pool).await;
    let (op, op2) = (format!("op-{m}"), format!("op2-{m}"));
    let r1 = insert(
        &pool,
        "admin.action",
        &admin(&op, "wallet.credit", &format!("user:alpha-{m}"), "ok"),
        40.0,
    )
    .await;
    let r2 = insert(
        &pool,
        "admin.action",
        &admin(&op2, "x", "", &format!("failed: beta-{m}")),
        30.0,
    )
    .await;
    let r3 = insert(
        &pool,
        "wallet.changed",
        &wallet(&format!("alpha-{m}"), "gold", 5, 5, "q", "l"),
        20.0,
    )
    .await;
    let r4 = insert(
        &pool,
        "group.created",
        &payload(groupsevents::Created {
            group_id: format!("gamma-{m}"),
            name: format!("BETA-{m} guild"),
            creator_id: "c".into(),
            join_policy: "open".into(),
        }),
        10.0,
    )
    .await;
    let store = Store::new(pool.clone());
    let upper_alpha = format!("ALPHA-{}", m.to_uppercase());
    let beta = format!("beta-{m}");
    let literal_pct = format!("{m}%");
    let cases: Vec<(LogFilter, Vec<i64>)> = vec![
        (filter(None, None, &m), vec![r4, r3, r2, r1]),
        (filter(None, None, &upper_alpha), vec![r3, r1]),
        (filter(None, None, &beta), vec![r4, r2]),
        (filter(None, None, &literal_pct), vec![]),
        (filter(Some("wallet.changed"), None, &m), vec![r3]),
        (filter(Some("admin.action"), None, &m), vec![r2, r1]),
        (filter(None, Some(op.as_str()), &m), vec![r1]),
        (filter(None, Some(SYSTEM_ACTOR), &m), vec![r4, r3]),
        (filter(Some("admin.action"), Some(op2.as_str()), &beta), vec![r2]),
        (filter(Some("group.created"), Some(op.as_str()), &m), vec![]),
    ];
    let mut got = Vec::new();
    for (f, _) in &cases {
        let page = store.log_page(f, None, PAGE_SIZE).await.unwrap();
        let total = store.log_total(f).await.unwrap();
        got.push((page.rows.iter().map(|r| r.id).collect::<Vec<_>>(), total, page.rows));
    }
    let unfiltered = store.log_total(&LogFilter::default()).await.unwrap();
    delete(&pool, &[r1, r2, r3, r4]).await;

    for ((f, want), (ids, total, rows)) in cases.iter().zip(&got) {
        assert_eq!(ids, want, "{f:?}");
        assert_eq!(*total, want.len() as i64, "{f:?}");
        for row in rows {
            assert_eq!(row.is_operator(), row.actor != SYSTEM_ACTOR, "{f:?}");
        }
    }
    assert!(unfiltered >= 4);
}

/// The actor options are the distinct non-empty operator logins of `admin.action` rows,
/// sorted, then `system`; an `actor` key on another topic's payload is not an operator.
/// Assumes the shared DB holds fewer than 50 distinct operator logins (the option cap).
#[tokio::test(flavor = "multi_thread")]
async fn actor_options_are_operator_logins_then_system() {
    let Some(pool) = test_pool().await else { return };
    let m = marker(&pool).await;
    let op = format!("op-{m}");
    // Byte order differs from a linguistic collation for these: an upper-case login sorts
    // before every lower-case one, and a hyphen is not skipped ("op-z" before "opa").
    let upper = format!("Pz-{m}");
    let hyphen = format!("op-z{m}");
    let plain = format!("opa-{m}");
    let not_op = format!("notop-{m}");
    let ids = vec![
        insert(&pool, "admin.action", &admin(&op, "a", "", ""), 0.0).await,
        insert(&pool, "admin.action", &admin(&op, "b", "", ""), 0.0).await,
        insert(&pool, "admin.action", &admin("", "c", "", ""), 0.0).await,
        insert(&pool, "admin.action", &admin(&upper, "d", "", ""), 0.0).await,
        insert(&pool, "admin.action", &admin(&hyphen, "e", "", ""), 0.0).await,
        insert(&pool, "admin.action", &admin(&plain, "f", "", ""), 0.0).await,
        insert(&pool, "wallet.changed", &json!({"actor": not_op, "user_id": "x"}), 0.0).await,
    ];
    let options = Store::new(pool.clone()).actor_options().await.unwrap();
    delete(&pool, &ids).await;

    assert_eq!(options.last().map(String::as_str), Some(SYSTEM_ACTOR));
    assert_eq!(options.iter().filter(|a| **a == op).count(), 1, "{options:?}");
    assert!(!options.contains(&not_op), "{options:?}");
    assert!(!options.iter().any(String::is_empty), "{options:?}");
    for login in [&upper, &hyphen, &plain] {
        assert!(options.contains(login), "{login} missing from {options:?}");
    }
    let logins = &options[..options.len() - 1];
    let mut sorted = logins.to_vec();
    sorted.sort();
    sorted.dedup();
    assert_eq!(logins, sorted.as_slice());
}
