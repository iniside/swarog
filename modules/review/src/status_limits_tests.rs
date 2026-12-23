//! The bounds of `report_status` and `set_required_checks`, the repository cap and the 90-day prune.

use bus::{AnyTx, Delivery};
use reviewapi::{
    MAX_REPOSITORY_STATUSES, MAX_REQUIRED_CHECKS, MAX_REVISION_STATUSES, MAX_STATUS_CONTEXT_BYTES,
    MAX_STATUS_DESCRIPTION_BYTES, MAX_STATUS_URL_BYTES, STATUS_FAILURE, STATUS_RETENTION_DAYS, STATUS_SUCCESS,
};

use super::purge::reader;
use super::statuses::{report_with, reporter, require, stored, TOKEN};
use super::*;
use crate::checks::{REPOSITORY_FULL, REVISION_FULL};

async fn send(
    f: &Fixture,
    repository: &str,
    context: &str,
    state: &str,
    description: &str,
    url: &str,
) -> Result<(), Error> {
    f.svc
        .report_status(
            TOKEN.into(),
            repository.into(),
            rev('a'),
            context.into(),
            state.into(),
            description.into(),
            url.into(),
        )
        .await
}

fn invalid(result: Result<impl std::fmt::Debug, Error>, what: &str) {
    assert_err(result, Status::Invalid, "", what);
}

#[tokio::test]
async fn each_field_of_a_report_is_bounded_at_its_edge() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        reporter(&f, &repository);
        let r = repository.as_str();
        let url = |len: usize| format!("{:u<len$}", "https://ci.example/");

        let refused = [
            ("", "no context"),
            (" build", "a leading space"),
            ("build ", "a trailing space"),
            ("build\nok", "a line break"),
            ("build\u{a0}ok", "a space that is not a space"),
            ("build\u{202e}ko", "a reversed name"),
            ("build\u{200b}", "an invisible character"),
        ];
        for (context, what) in refused {
            invalid(send(&f, r, context, STATUS_SUCCESS, "", "").await, what);
        }
        invalid(
            send(&f, r, &"c".repeat(MAX_STATUS_CONTEXT_BYTES + 1), STATUS_SUCCESS, "", "").await,
            "a context over the cap",
        );
        for state in ["", "SUCCESS", "cancelled"] {
            invalid(send(&f, r, "build", state, "", "").await, state);
        }
        invalid(
            send(
                &f,
                r,
                "build",
                STATUS_SUCCESS,
                &"d".repeat(MAX_STATUS_DESCRIPTION_BYTES + 1),
                "",
            )
            .await,
            "a description over the cap",
        );
        for (bad, what) in [
            ("red\u{1b}[31m", "a terminal escape"),
            ("passed\u{202e}deliaf", "a text-direction override"),
            ("pas\u{200b}sed", "a zero-width space"),
            ("\u{feff}passed", "a byte order mark"),
        ] {
            invalid(send(&f, r, "build", STATUS_SUCCESS, bad, "").await, what);
        }
        for bad in [
            "ftp://ci.example/1",
            "javascript:alert(1)",
            "https:ci.example",
            "https://",
            "https:///run",
            "ci.example/1",
            "https://bot:secret@ci.example/1",
            "https://bot@ci.example/1",
            "https://@ci.example/1",
            "https://ci.example:port/",
            "https://ci.example/a b",
            "https://ci.exa\tmple/",
            "https://ci.example\\@evil.example/",
        ] {
            invalid(send(&f, r, "build", STATUS_SUCCESS, "", bad).await, bad);
        }
        invalid(
            send(&f, r, "build", STATUS_SUCCESS, "", &url(MAX_STATUS_URL_BYTES + 1)).await,
            "an address over the cap",
        );
        assert_eq!(stored(&p, r).await, 0);

        let context = "ż".repeat(MAX_STATUS_CONTEXT_BYTES / 2);
        let description = "d".repeat(MAX_STATUS_DESCRIPTION_BYTES);
        send(
            &f,
            r,
            &context,
            STATUS_SUCCESS,
            &description,
            &url(MAX_STATUS_URL_BYTES),
        )
        .await
        .unwrap();
        send(
            &f,
            r,
            "build / win 64",
            STATUS_SUCCESS,
            "",
            "http://10.0.0.7:8080/run?id=1#log",
        )
        .await
        .unwrap();
        assert_eq!(stored(&p, r).await, 2);
    })
    .await;
}

#[tokio::test]
async fn a_revision_holds_its_cap_of_contexts_and_still_takes_a_known_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        reporter(&f, &repository);
        for i in 0..MAX_REVISION_STATUSES {
            send(&f, &repository, &format!("check-{i}"), STATUS_SUCCESS, "", "")
                .await
                .unwrap();
        }
        assert_err(
            send(&f, &repository, "one-more", STATUS_SUCCESS, "", "").await,
            Status::Conflict,
            REVISION_FULL,
            "a context past the cap",
        );
        send(&f, &repository, "check-7", STATUS_FAILURE, "", "").await.unwrap();
        report_with(&f, TOKEN, &repository, &rev('b'), "one-more", STATUS_SUCCESS)
            .await
            .unwrap();
        assert_eq!(stored(&p, &repository).await, MAX_REVISION_STATUSES as i64 + 1);
    })
    .await;
}

#[tokio::test]
async fn the_required_list_is_bounded_and_names_a_check_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = reader(&f, &repository, "Boss#0001");
        f.authz.grant_action(&boss, Some(&repository), lorehubapi::OWNER_ACTION);
        let names: Vec<String> = (0..=MAX_REQUIRED_CHECKS).map(|i| format!("check-{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        invalid(require(&f, &boss, &repository, &names, 0).await, "one over the cap");
        invalid(
            require(&f, &boss, &repository, &["a", "b", "a"], 0).await,
            "named twice",
        );
        invalid(require(&f, &boss, &repository, &["a", ""], 0).await, "an empty name");
        invalid(
            require(&f, &boss, &repository, &["a "], 0).await,
            "a name no report can have",
        );
        invalid(require(&f, &boss, &repository, &["a"], -1).await, "a negative revision");
        let set = require(&f, &boss, &repository, &names[1..], 0).await.unwrap();
        assert_eq!((set.contexts.len(), set.revision), (MAX_REQUIRED_CHECKS, 1));
    })
    .await;
}

/// Plants `count` statuses, one per revision, reported one second apart and the first the oldest.
async fn plant_statuses(pool: &PgPool, repository: &str, count: i64) {
    sqlx::query(
        "INSERT INTO review.revision_statuses \
           (repository, revision, context, state, description, url, reporter_handle, updated_at) \
         SELECT $1, lpad(to_hex(i), 64, '0'), 'build', 'success', '', '', '', now() - interval '1 day' + i * interval '1 second' \
         FROM generate_series(1, $2::int8) AS i",
    )
    .bind(repository)
    .bind(count)
    .execute(pool)
    .await
    .unwrap();
}

async fn holds(pool: &PgPool, repository: &str, revision: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM review.revision_statuses WHERE repository = $1 AND revision = $2)")
        .bind(repository)
        .bind(revision)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn set_head(pool: &PgPool, merge_request_id: &str, head: &str) {
    sqlx::query("UPDATE review.merge_requests SET source_head = $2 WHERE id = $1::uuid")
        .bind(merge_request_id)
        .bind(head)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn at_the_repository_cap_the_oldest_status_off_an_open_head_makes_room() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let ci = reporter(&f, &repository);
        let planted = |i: i64| format!("{i:064x}");
        plant_statuses(&p, &repository, MAX_REPOSITORY_STATUSES).await;
        let old = create_with(&f, &ci, &repository, &lore_id(), 0, &[]).await;
        set_head(&p, &old.id, &planted(1)).await;
        let new = create_with(&f, &ci, &repository, &lore_id(), 0, &[]).await;

        report_with(&f, TOKEN, &repository, &new.source_head, "build", STATUS_SUCCESS)
            .await
            .unwrap();
        assert_eq!(stored(&p, &repository).await, MAX_REPOSITORY_STATUSES);
        assert!(holds(&p, &repository, &new.source_head).await);
        assert!(
            holds(&p, &repository, &planted(1)).await,
            "an open merge request has it"
        );
        assert!(!holds(&p, &repository, &planted(2)).await, "the oldest that may go");
        assert!(holds(&p, &repository, &planted(3)).await);

        // Every status sits on the open head: nothing may go.
        sqlx::query(
            "UPDATE review.revision_statuses SET context = 'c-' || revision, revision = $2 WHERE repository = $1",
        )
        .bind(&repository)
        .bind(&new.source_head)
        .execute(&p)
        .await
        .unwrap();
        assert_err(
            report_with(&f, TOKEN, &repository, &rev('a'), "build", STATUS_SUCCESS).await,
            Status::Conflict,
            REPOSITORY_FULL,
            "a report nothing can make room for",
        );
        let known = format!("c-{}", planted(1));
        report_with(&f, TOKEN, &repository, &new.source_head, &known, STATUS_FAILURE)
            .await
            .unwrap();
        assert_eq!(stored(&p, &repository).await, MAX_REPOSITORY_STATUSES);
    })
    .await;
}

/// The rows of `review.revision_statuses` read so far, those of `pool`'s one connection included.
async fn rows_read(pool: &PgPool) -> i64 {
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query_scalar(
        "SELECT seq_tup_read + coalesce(idx_tup_fetch, 0) FROM pg_stat_all_tables \
         WHERE schemaname = 'review' AND relname = 'revision_statuses'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Statistics taken while the table was empty make the planner expect one row and nest its loops: a search run
/// again for each of 20,000 rows takes minutes, under the repository's lock. Only the store's own statements run
/// under the time limit.
#[tokio::test]
async fn at_the_cap_statistics_older_than_the_rows_slow_no_statement() {
    let Some(pool) = test_pool().await else { return };
    let (database, own) = super::schema::throwaway_database(&pool).await;
    let limited = super::schema::pool_of(&database, 1, "10s").await;
    let (p, timed) = (own.clone(), limited.clone());
    let outcome = tokio::spawn(async move {
        let ctx = Context::with_db(p.clone());
        let module = Review::new();
        module.register(&ctx).unwrap();
        module.migrate(&ctx).await.unwrap();
        let run = |sql: &'static str| sqlx::raw_sql(sql).execute(&p);
        run("ALTER TABLE review.revision_statuses SET (autovacuum_enabled = off); \
             ALTER TABLE review.merge_requests SET (autovacuum_enabled = off)")
        .await
        .unwrap();
        let repository = lore_id();
        plant_statuses(&p, &repository, MAX_REPOSITORY_STATUSES).await;
        run("DELETE FROM review.revision_statuses").await.unwrap();
        run("ANALYZE review.revision_statuses, review.merge_requests")
            .await
            .unwrap();
        plant_statuses(&p, &repository, MAX_REPOSITORY_STATUSES).await;
        sqlx::query(
            "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, base_head, \
               title, description, author_id, author_handle, state, draft, labels) \
             SELECT gen_random_uuid(), $1, 'b' || i, 'main', lpad(to_hex(i), 64, '0'), '', 't', '', 'u', 'u', 'open', \
               false, '{}' FROM generate_series(1, 2000) AS i",
        )
        .bind(&repository)
        .execute(&p)
        .await
        .unwrap();
        let store = crate::store::Store { pool: timed.clone() };

        sqlx::query(
            "INSERT INTO review.required_checks (repository, contexts, revision, updated_by, updated_at) \
             VALUES ($1, '{build}', 1, 'u', now())",
        )
        .bind(&repository)
        .execute(&p)
        .await
        .unwrap();
        let heads: Vec<String> = (1..=100).map(|i| format!("{i:064x}")).collect();
        let heads: Vec<(&str, &str)> = heads.iter().map(|h| (repository.as_str(), h.as_str())).collect();
        let before = rows_read(&timed).await;
        let states = store
            .required_states(&store.pool, &heads)
            .await
            .expect("the states of a full page");
        assert_eq!(states.len(), 100);
        // One key lookup per head, not the whole repository for each.
        let read = rows_read(&timed).await - before;
        assert!((100..1_000).contains(&read), "{read} rows read for 100 heads");

        let mut tx = timed.begin().await.unwrap();
        let dropped = store.drop_oldest_statuses_tx(&mut tx, &repository, 1).await;
        assert_eq!(dropped.expect("room among 2,000 open heads"), 1);
        tx.commit().await.unwrap();
        assert!(holds(&p, &repository, &format!("{:064x}", 2000)).await);
        assert!(!holds(&p, &repository, &format!("{:064x}", 2001)).await);

        run("UPDATE review.revision_statuses SET updated_at = updated_at - interval '100 days'")
            .await
            .unwrap();
        let mut tx = timed.begin().await.unwrap();
        let pruned = store.prune_statuses_tx(&mut tx, 5_000).await;
        assert_eq!(pruned.expect("a full prune batch"), 5_000);
        tx.rollback().await.unwrap();

        run("UPDATE review.revision_statuses SET context = revision, revision = lpad('1', 64, '0')")
            .await
            .unwrap();
        let mut tx = timed.begin().await.unwrap();
        let dropped = store.drop_oldest_statuses_tx(&mut tx, &repository, 1).await;
        assert_eq!(dropped.expect("a search that finds nothing to drop"), 0);
    })
    .await;
    limited.close().await;
    own.close().await;
    super::schema::drop_database(&pool, &database).await;
    outcome.unwrap();
}

/// Two merge requests may have one head: a status on it stays while either is open.
#[tokio::test]
async fn a_head_of_two_requests_keeps_its_status_until_both_are_closed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let ci = reporter(&f, &repository);
        plant_statuses(&p, &repository, 2).await;
        let shared = format!("{:064x}", 1);
        let first = create_with(&f, &ci, &repository, &lore_id(), 0, &[]).await;
        let second = create_with(&f, &ci, &repository, &lore_id(), 0, &[]).await;
        for request in [&first, &second] {
            set_head(&p, &request.id, &shared).await;
        }
        let drop_one = || async {
            let mut tx = p.begin().await.unwrap();
            let dropped = f
                .svc
                .store
                .drop_oldest_statuses_tx(&mut tx, &repository, 1)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            dropped
        };
        require(&f, &boss(&f, &repository), &repository, &["build"], 0)
            .await
            .unwrap();
        let head = (repository.as_str(), shared.as_str());
        let states = f
            .svc
            .store
            .required_states(&f.svc.store.pool, &[head, head])
            .await
            .unwrap();
        assert_eq!(
            states[&(repository.clone(), shared.clone())],
            vec![("build".to_string(), STATUS_SUCCESS.to_string())],
            "a head named twice is read once"
        );

        set_state(&p, &first.id, "closed").await;
        assert_eq!(drop_one().await, 1);
        assert!(holds(&p, &repository, &shared).await, "the second request is open");
        assert_eq!(drop_one().await, 0);
        set_state(&p, &second.id, "closed").await;
        assert_eq!(drop_one().await, 1);
        assert!(!holds(&p, &repository, &shared).await);
    })
    .await;
}

fn boss(f: &Fixture, repository: &str) -> String {
    let boss = reader(f, repository, "Boss#0001");
    f.authz.grant_action(&boss, Some(repository), lorehubapi::OWNER_ACTION);
    boss
}

#[tokio::test]
async fn making_room_passes_by_a_row_the_prune_holds() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        plant_statuses(&p, &repository, 3).await;
        let planted = |i: i64| format!("{i:064x}");
        let mut pruning = p.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM review.revision_statuses WHERE repository = $1 AND revision = $2 FOR UPDATE")
            .bind(&repository)
            .bind(planted(1))
            .execute(&mut *pruning)
            .await
            .unwrap();
        let mut tx = p.begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout = '5s'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let dropped = f.svc.store.drop_oldest_statuses_tx(&mut tx, &repository, 1).await;
        assert_eq!(dropped.expect("no wait for the held row"), 1);
        tx.commit().await.unwrap();
        pruning.rollback().await.unwrap();
        assert!(holds(&p, &repository, &planted(1)).await);
        assert!(!holds(&p, &repository, &planted(2)).await, "the oldest nobody holds");
    })
    .await;
}

async fn fire(f: &Fixture, pool: &PgPool, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let delivery = Delivery {
        event_id: "review-test",
        tx: AnyTx::new(&mut *tx),
    };
    let event = schedulerevents::Fired { name: name.to_string() };
    crate::statuses::on_fired(f.svc.clone(), delivery, event).await.unwrap();
    tx.commit().await.unwrap();
}

async fn age(pool: &PgPool, repository: &str, revision: &str, days: i32) {
    sqlx::query(
        "UPDATE review.revision_statuses SET updated_at = now() - make_interval(days => $3, mins => 1) \
         WHERE repository = $1 AND revision = $2",
    )
    .bind(repository)
    .bind(revision)
    .bind(days)
    .execute(pool)
    .await
    .unwrap();
}

/// One test, since a fire prunes every repository: an aged row of another test would go with it.
#[tokio::test]
async fn the_prune_drops_old_statuses_in_batches_but_not_those_of_an_open_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let ci = reporter(&f, &repository);
        let open = create_with(&f, &ci, &repository, &lore_id(), 0, &[]).await;
        let closed = create_with(&f, &ci, &repository, &lore_id(), 0, &[]).await;
        set_state(&p, &closed.id, "closed").await;
        let (fresh, renewed) = (rev('a'), rev('b'));
        for revision in [&open.source_head, &closed.source_head, &fresh, &renewed] {
            report_with(&f, TOKEN, &repository, revision, "build", STATUS_SUCCESS)
                .await
                .unwrap();
        }
        age(&p, &repository, &open.source_head, STATUS_RETENTION_DAYS).await;
        age(&p, &repository, &closed.source_head, STATUS_RETENTION_DAYS).await;
        age(&p, &repository, &fresh, STATUS_RETENTION_DAYS - 1).await;
        age(&p, &repository, &renewed, STATUS_RETENTION_DAYS).await;

        fire(&f, &p, "another-schedule").await;
        assert_eq!(stored(&p, &repository).await, 4);

        // A report under way holds its row: the prune passes it by instead of waiting.
        let mut reporting = p.begin().await.unwrap();
        sqlx::query("UPDATE review.revision_statuses SET updated_at = now() WHERE repository = $1 AND revision = $2")
            .bind(&repository)
            .bind(&renewed)
            .execute(&mut *reporting)
            .await
            .unwrap();
        fire(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
        reporting.commit().await.unwrap();
        assert!(holds(&p, &repository, &open.source_head).await, "an open head");
        assert!(!holds(&p, &repository, &closed.source_head).await, "a closed one");
        assert!(holds(&p, &repository, &fresh).await, "not old enough");
        assert!(holds(&p, &repository, &renewed).await, "reported again");

        set_state(&p, &open.id, "closed").await;
        age(&p, &repository, &fresh, STATUS_RETENTION_DAYS + 1).await;
        let mut tx = p.begin().await.unwrap();
        let first = f.svc.store.prune_statuses_tx(&mut tx, 1).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(first, 1);
        assert!(!holds(&p, &repository, &fresh).await, "the oldest goes first");
        assert!(holds(&p, &repository, &open.source_head).await, "past the batch");
    })
    .await;
}
