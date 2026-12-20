//! lorehub as a webhooks source: each fact requests one dispatch in its own transaction, with a
//! public payload within the webhooks data limit, and `start` declares the source in the
//! background in a process without the webhooks module.

use super::*;
use crate::catalog::CatalogState;
use crate::webhook_source::{self, rfc3339, BRANCH_CREATED, BRANCH_DELETED, BRANCH_PUSHED, LOCK_CHANGED};
use serde_json::json;
use webhooksevents::{DispatchRequested, MAX_DATA_BYTES};

/// The dispatches requested for `id`, oldest first.
async fn dispatches(pool: &PgPool, id: &RepositoryId) -> Vec<DispatchRequested> {
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = $1 AND payload->>'resource' = $2 ORDER BY tie_breaker",
    )
    .bind(webhooksevents::DISPATCH_REQUESTED.topic())
    .bind(to_hex(id))
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|row| serde_json::from_value(row).unwrap())
        .collect()
}

/// The `at` of every `lorehub.events` row of `id` as RFC 3339 UTC.
async fn event_ats(pool: &PgPool, id: &RepositoryId) -> Vec<String> {
    sqlx::query_scalar(
        r#"SELECT to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') FROM lorehub.events WHERE repository = $1"#,
    )
    .bind(&id[..])
    .fetch_all(pool)
    .await
    .unwrap()
}

fn types(sent: &[DispatchRequested]) -> Vec<&str> {
    sent.iter().map(|d| d.event_type.as_str()).collect()
}

#[tokio::test]
async fn each_fact_requests_one_dispatch_with_its_public_payload() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert!(
        dispatches(&pool, &id).await.is_empty(),
        "a seeded creation sends no webhook"
    );

    let dev = branch(DEV, "dev", 0xcc);
    let hint = Hint {
        branch: dev.id.clone(),
        revision: dev.head.clone(),
        pushed_by: "p1".into(),
        revision_number: 7,
    };
    reads.set_branches(vec![branch(MAIN, "main", 0xbb), dev.clone()]);
    reads.set_locks(vec![lock("p1")]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[hint]).await.unwrap();
    reads.set_branches(vec![branch(MAIN, "main", 0xbb)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let sent = dispatches(&pool, &id).await;
    assert_eq!(
        types(&sent),
        vec![BRANCH_PUSHED, BRANCH_CREATED, LOCK_CHANGED, BRANCH_DELETED],
        "one dispatch per fact that is not a seeded creation"
    );
    assert_eq!(events(&pool, &id).await.len(), sent.len() + 1);
    let repository = json!({"id": to_hex(&id), "name": "repo"});
    let (main_id, dev_id) = (to_hex(&MAIN), to_hex(&DEV));
    let want = vec![
        json!({
            "repository": repository, "branch": {"id": main_id, "name": "main"},
            "previous_head": to_hex(&[0xaa; 32]), "head": to_hex(&[0xbb; 32]), "pushed_by": null,
            "first_push": false, "on_default_branch": false, "revisions": [], "revisions_truncated": false,
        }),
        json!({
            "repository": repository, "branch": {"id": dev_id, "name": "dev"}, "head": to_hex(&[0xcc; 32]),
            "pushed_by": "p1", "on_default_branch": false, "revisions": [], "revisions_truncated": false,
        }),
        json!({
            "repository": repository, "branch": {"id": main_id, "name": "main"},
            "path": "Content/Maps/Level1.umap", "owner": "p1", "locked": true,
        }),
        json!({"repository": repository, "branch": {"id": dev_id, "name": "dev"}, "last_head": to_hex(&[0xcc; 32])}),
    ];
    let data: Vec<serde_json::Value> = sent.iter().map(|d| d.data.clone()).collect();
    assert_eq!(data, want);
    let ats = event_ats(&pool, &id).await;
    for d in &sent {
        assert_eq!((d.source.as_str(), d.kind.as_str()), ("lorehub", KIND));
        assert_eq!((d.resource.clone(), d.event_version), (to_hex(&id), 1));
        assert!(
            ats.contains(&d.occurred_at),
            "timestamped with its event row: {}",
            d.occurred_at
        );
    }
}

#[tokio::test]
async fn a_rolled_back_reconcile_requests_no_dispatch() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.set_branches(vec![branch(MAIN, "main", 0xbb)]);
    let malformed = Lock {
        branch: vec![1; 3],
        ..lock("p1")
    };
    reads.set_locks(vec![malformed]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[])
        .await
        .expect_err("a lock on a 3-byte branch id breaks its CHECK");
    assert!(
        dispatches(&pool, &id).await.is_empty(),
        "the push's dispatch rolled back with the push"
    );
}

#[tokio::test]
async fn a_lock_on_a_branch_lorehub_no_longer_has_names_no_branch() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);
    reads.set_locks(vec![Lock {
        branch: DEV.to_vec(),
        ..lock("p1")
    }]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let sent = dispatches(&pool, &id).await;
    assert_eq!(types(&sent), vec![BRANCH_DELETED, LOCK_CHANGED]);
    assert_eq!(sent[1].data["branch"], json!({"id": to_hex(&DEV), "name": ""}));
}

/// Revision `n` of a test line.
fn sig(n: u16) -> Signature {
    let mut signature = [0xee; 32];
    signature[..2].copy_from_slice(&n.to_be_bytes());
    signature
}

#[tokio::test]
async fn a_push_of_fifty_long_messages_is_cut_to_the_data_limit() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let at = |n: u16| Branch {
        id: MAIN.to_vec(),
        name: "main".into(),
        head: sig(n).to_vec(),
        fork_point: None,
    };
    reads.set_branches(vec![at(0)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    {
        // A quote is escaped in JSON, so each message takes twice its bytes.
        let long = "\"".repeat(lorehubevents::MAX_MESSAGE_BYTES);
        let mut parents = reads.parents.lock().unwrap();
        let mut messages = reads.messages.lock().unwrap();
        for n in 1..=50 {
            parents.insert(sig(n), sig(n - 1));
            messages.insert(sig(n).to_vec(), long.clone());
        }
    }
    reads.set_branches(vec![at(50)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let pushed = events(&pool, &id).await.pop().unwrap();
    let carried = pushed.1["revisions"].as_array().unwrap().clone();
    assert_eq!((carried.len(), &pushed.1["revisions_truncated"]), (50, &json!(false)));
    let sent = dispatches(&pool, &id).await;
    assert_eq!(types(&sent), vec![BRANCH_PUSHED]);
    let data = &sent[0].data;
    assert!(serde_json::to_vec(data).unwrap().len() <= MAX_DATA_BYTES);
    assert_eq!(data["revisions_truncated"], true);
    let kept = data["revisions"].as_array().unwrap();
    assert!(!kept.is_empty() && kept.len() < 50, "cut to fit: {} kept", kept.len());
    for (kept, carried) in kept.iter().zip(&carried) {
        assert_eq!(kept["signature"], carried["signature"], "the newest revisions stay");
        assert_eq!(kept["message"], carried["message"]);
    }
}

#[tokio::test]
async fn a_rename_requests_repository_changed() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let store = store::Store::new(pool.clone());
    service::rename_granted(&store, &bus, &id, "renamed".into(), "p9".into())
        .await
        .unwrap();

    let sent = dispatches(&pool, &id).await;
    assert_eq!(types(&sent), vec![webhook_source::REPOSITORY_CHANGED]);
    assert_eq!(
        sent[0].data,
        json!({"repository": {"id": to_hex(&id), "name": "renamed"}, "change": "renamed", "by": "p9"})
    );
}

#[test]
fn the_declaration_offers_the_five_lorehub_types() {
    let declared = webhook_source::declaration();
    assert_eq!((declared.source.as_str(), declared.kind.as_str()), ("lorehub", KIND));
    assert_eq!(declared.manage_actions, vec!["admin".to_string(), "owner".to_string()]);
    assert_eq!(declared.declared_version, webhook_source::DECLARED_VERSION);
    let names: Vec<&str> = declared.event_types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            BRANCH_PUSHED,
            BRANCH_CREATED,
            BRANCH_DELETED,
            LOCK_CHANGED,
            webhook_source::REPOSITORY_CHANGED
        ]
    );
    assert_eq!(BRANCH_PUSHED, "branch.pushed");
    for t in &declared.event_types {
        assert_eq!((t.version, t.read_action.as_str()), (1, "read"), "{}", t.name);
        assert!(!t.description.is_empty());
    }
}

#[test]
fn a_commit_time_is_rfc_3339_utc() {
    assert_eq!(rfc3339(1_700_000_000_123_456), "2023-11-14T22:13:20.123456Z");
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000000Z");
}

#[tokio::test]
async fn the_declaration_retries_turns_ready_and_repeats_daily() {
    let state = Arc::new(CatalogState::new("pending".into()));
    let ready = catalog::readiness_check(webhook_source::READY_CHECK, state.clone());
    let answers = Mutex::new(VecDeque::from([false, false, true, true]));
    let verdicts = Mutex::new(Vec::new());
    let (enough, mut stop) = tokio::sync::oneshot::channel::<()>();
    let mut enough = Some(enough);
    let mut slept = Vec::new();
    let declaring = webhook_source::keep_declared(
        &state,
        |pause| -> Nap {
            slept.push(pause);
            if slept.len() < 4 {
                return Box::pin(std::future::ready(()));
            }
            if let Some(enough) = enough.take() {
                let _ = enough.send(());
            }
            Box::pin(std::future::pending())
        },
        || {
            verdicts.lock().unwrap().push(state.get());
            let lands = answers.lock().unwrap().pop_front().unwrap();
            async move {
                if lands {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("durable plane down"))
                }
            }
        },
    );
    tokio::select! {
        _ = declaring => unreachable!("the loop never returns"),
        _ = &mut stop => {}
    }

    assert_eq!(
        slept,
        vec![
            FIRST_BACKOFF,
            FIRST_BACKOFF * 2,
            webhook_source::REDECLARE_EVERY,
            webhook_source::REDECLARE_EVERY
        ]
    );
    let verdicts = verdicts.into_inner().unwrap();
    assert_eq!(verdicts.len(), 4, "two failures, the landing one and the daily repeat");
    assert!(
        verdicts[..3].iter().all(Result::is_err),
        "red until one lands: {verdicts:?}"
    );
    assert!(verdicts[2].as_ref().unwrap_err().contains("durable plane down"));
    assert_eq!(verdicts[3], Ok(()));
    assert_eq!(ready.run().await, Ok(()));
}

#[tokio::test]
async fn start_declares_the_source_in_a_process_without_webhooks() {
    let _serial = SERIAL.lock().await;
    let Some((pool, _, _, _)) = bridge().await else {
        return;
    };
    let ctx = Context::with_db_and_transport(pool.clone(), asyncevents::testing::transport(pool.clone()).handle());
    let module = init_on(&ctx, FakeCatalog::new([]), env(&[]), Arc::new(Unused), Arc::new(Unused)).unwrap();
    let mut checks = ready_checks(&ctx, webhook_source::READY_CHECK);
    assert_eq!(checks.len(), 1);
    let ready = checks.remove(0);
    assert!(ready.run().await.is_err(), "red before the first declaration");

    module.start(&ctx).await.unwrap();
    for _ in 0..200 {
        if ready.run().await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(ready.run().await, Ok(()), "green once the declaration committed");
    module.stop(&ctx).await.unwrap();
    let latest: serde_json::Value =
        sqlx::query_scalar("SELECT payload FROM asyncevents.events WHERE topic = $1 ORDER BY tie_breaker DESC LIMIT 1")
            .bind(webhooksevents::SOURCE_DECLARED.topic())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(latest, serde_json::to_value(webhook_source::declaration()).unwrap());
}
