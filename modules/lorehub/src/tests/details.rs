//! `update_details`: who may edit, what a topic and a description become, the compare against the shown
//! values, and the `topics` column's migration.

use super::user::{as_user, assert_refused, insert_named, ops, Loreserver, Ops};
use super::*;
use crate::details::{DETAILS_CHANGED, MALFORMED_TOPIC, MAY_NOT_EDIT_DETAILS, TOO_MANY_TOPICS};
use crate::service::READ;
use crate::user::MALFORMED_DESCRIPTION;
use lorehubapi::{User, ADMIN_ACTION, MAX_DESCRIPTION_BYTES, MAX_TOPICS, MAX_TOPIC_BYTES};

type Stored = (Option<String>, Vec<String>);

/// A repository `p1` administers, its details never set.
async fn administered() -> Option<(Ops, RepositoryId)> {
    let t = ops(Loreserver::Absent, None).await?;
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/details").await;
    t.authz.holds_on("p1", &id, &[READ, ADMIN_ACTION]);
    Some((t, id))
}

async fn stored(t: &Ops, id: &RepositoryId) -> Stored {
    sqlx::query_as("SELECT description, topics FROM lorehub.repositories WHERE id = $1")
        .bind(&id[..])
        .fetch_one(&t.pool)
        .await
        .unwrap()
}

fn never_set() -> Stored {
    (None, Vec::new())
}

fn set(description: &str, topics: &[&str]) -> Stored {
    (Some(description.into()), names(topics))
}

/// `caller` sets `new` over `shown`.
async fn edit(t: &Ops, caller: &str, id: &RepositoryId, new: &Stored, shown: &Stored) -> Result<(), Error> {
    let (description, topics) = new.clone();
    let (shown_description, shown_topics) = shown.clone();
    let description = description.expect("an edit always sends a description");
    t.user
        .update_details(
            as_user(caller),
            to_hex(id),
            description,
            topics,
            shown_description,
            shown_topics,
        )
        .await
}

#[tokio::test]
async fn an_admin_and_an_owner_edit_a_reader_may_not_and_a_stranger_finds_nothing() {
    let Some((t, id)) = administered().await else { return };
    t.authz.holds_on("owner", &id, &[READ, OWNER_ACTION]);
    t.authz.holds_on("reader", &id, &[READ, "write"]);

    let new = set("Refused", &["refused"]);
    assert_refused(
        edit(&t, "reader", &id, &new, &never_set()).await,
        Status::Forbidden,
        MAY_NOT_EDIT_DETAILS,
    );
    assert_refused(
        edit(&t, "stranger", &id, &new, &never_set()).await,
        Status::NotFound,
        UNKNOWN_REPOSITORY,
    );
    assert_eq!(stored(&t, &id).await, never_set(), "a refusal writes nothing");
    let unknown = fresh_id(&t.pool).await;
    t.authz.holds_on("p1", &unknown, &[READ, ADMIN_ACTION]);
    assert_refused(
        edit(&t, "p1", &unknown, &new, &never_set()).await,
        Status::NotFound,
        UNKNOWN_REPOSITORY,
    );

    let first = set("A game", &["unreal", "rpg"]);
    edit(&t, "p1", &id, &first, &never_set()).await.expect("an admin edits");
    assert_eq!(stored(&t, &id).await, first);
    let cleared = set("", &[]);
    edit(&t, "owner", &id, &cleared, &first).await.expect("an owner edits");
    assert_eq!(stored(&t, &id).await, cleared, "cleared is empty, not NULL");

    let page = t.user.list(as_user("p1"), String::new(), 10).await.unwrap();
    let row = page.repositories.iter().find(|r| r.id == to_hex(&id)).unwrap();
    assert_eq!(row.description.as_deref(), Some(""));
}

#[tokio::test]
async fn an_edit_over_changed_details_is_a_conflict_and_writes_nothing() {
    let Some((t, id)) = administered().await else { return };
    let current = set("Current", &["one", "two"]);
    edit(&t, "p1", &id, &current, &never_set()).await.unwrap();

    let new = set("New", &["three"]);
    for shown in [
        never_set(),
        set("", &["one", "two"]),
        set("Older", &["one", "two"]),
        set("Current", &["one"]),
        set("Current", &["two", "one"]),
    ] {
        assert_refused(
            edit(&t, "p1", &id, &new, &shown).await,
            Status::Conflict,
            DETAILS_CHANGED,
        );
        assert_eq!(stored(&t, &id).await, current, "over {shown:?}");
    }
    edit(&t, "p1", &id, &new, &current).await.expect("over the stored ones");
}

/// A row whose `topics` is NULL reads as one with none.
#[tokio::test]
async fn null_topics_read_and_compare_as_none() {
    let Some((t, id)) = administered().await else { return };
    sqlx::query("UPDATE lorehub.repositories SET topics = NULL WHERE id = $1")
        .bind(&id[..])
        .execute(&t.pool)
        .await
        .unwrap();
    let page = t.user.list(as_user("p1"), String::new(), 10).await.unwrap();
    assert!(page.repositories[0].topics.is_empty());
    edit(&t, "p1", &id, &set("", &["rpg"]), &never_set()).await.unwrap();
    assert_eq!(stored(&t, &id).await, set("", &["rpg"]));
}

/// A browser sends CRLF, so a description stored with LF, or by a create with CRLF, comes back
/// with other bytes than the stored ones.
#[tokio::test]
async fn a_multi_line_description_is_stored_and_compared_with_lf() {
    let Some((t, id)) = administered().await else { return };
    edit(&t, "p1", &id, &set("one\r\ntwo\rthree", &[]), &never_set())
        .await
        .unwrap();
    assert_eq!(stored(&t, &id).await, set("one\ntwo\nthree", &[]));
    edit(
        &t,
        "p1",
        &id,
        &set("four\r\nfive", &[]),
        &set("one\r\ntwo\r\nthree", &[]),
    )
    .await
    .expect("the shown text sent back with CRLF is the stored one");

    sqlx::query("UPDATE lorehub.repositories SET description = E'made\\r\\nwith crlf' WHERE id = $1")
        .bind(&id[..])
        .execute(&t.pool)
        .await
        .unwrap();
    edit(&t, "p1", &id, &set("last", &[]), &set("made\nwith crlf", &[]))
        .await
        .expect("stored CRLF compares as LF");

    let lines = "\n".repeat(MAX_DESCRIPTION_BYTES);
    edit(
        &t,
        "p1",
        &id,
        &set(&lines.replace('\n', "\r\n"), &[]),
        &set("last", &[]),
    )
    .await
    .expect("the cap counts the LF text");
    assert_eq!(stored(&t, &id).await, set(&lines, &[]));
}

#[tokio::test]
async fn topics_are_lowered_and_deduplicated_and_a_bad_one_is_refused() {
    let Some((t, id)) = administered().await else { return };
    let longest = "a".repeat(MAX_TOPIC_BYTES);
    let ten: Vec<String> = (0..MAX_TOPICS).map(|n| format!("t{n}")).collect();
    let refuse = |topics: Vec<String>, reason: &'static str| {
        let (t, id) = (&t, &id);
        async move {
            let bad = (Some("d".to_string()), topics);
            assert_refused(edit(t, "p1", id, &bad, &never_set()).await, Status::Invalid, reason);
            let good = set("d", &[]);
            assert_refused(edit(t, "p1", id, &good, &bad).await, Status::Invalid, reason);
            assert_eq!(stored(t, id).await, never_set(), "{bad:?}");
        }
    };
    let too_long = format!("{longest}a");
    for bad in [
        "",
        "-a",
        "a-",
        "-",
        "a b",
        "a_b",
        "caf\u{e9}",
        "\u{212a}",
        "a\0",
        too_long.as_str(),
    ] {
        refuse(names(&["fine", bad]), MALFORMED_TOPIC).await;
    }
    let mut eleven = ten.clone();
    eleven.push("t10".into());
    refuse(eleven, TOO_MANY_TOPICS).await;

    let mut repeated = ten.clone();
    repeated.push("T0".into());
    edit(&t, "p1", &id, &(Some("d".into()), repeated), &never_set())
        .await
        .expect("a repeat is not an eleventh topic");
    assert_eq!(stored(&t, &id).await, (Some("d".into()), ten.clone()));

    let given = set("d", &["Unreal-5", "rpg", "unreal-5", longest.as_str(), "0"]);
    edit(&t, "p1", &id, &given, &(Some("d".into()), ten)).await.unwrap();
    assert_eq!(
        stored(&t, &id).await,
        set("d", &["unreal-5", "rpg", longest.as_str(), "0"]),
        "lowered, once each, in the order given"
    );
}

#[tokio::test]
async fn a_description_over_its_cap_or_with_a_nul_is_refused_new_and_shown() {
    let Some((t, id)) = administered().await else { return };
    let longest = "a".repeat(MAX_DESCRIPTION_BYTES);
    for bad in [format!("{longest}a"), "a\0".to_string()] {
        let (bad, good) = (set(&bad, &[]), set("d", &[]));
        for (new, shown) in [(&bad, &never_set()), (&good, &bad)] {
            assert_refused(
                edit(&t, "p1", &id, new, shown).await,
                Status::Invalid,
                MALFORMED_DESCRIPTION,
            );
        }
    }
    assert_eq!(stored(&t, &id).await, never_set());
    let longest = set(&longest, &[]);
    edit(&t, "p1", &id, &longest, &never_set()).await.unwrap();
    edit(&t, "p1", &id, &set("d", &[]), &longest).await.unwrap();
}

/// Both edits pass every check, then wait on the row this test holds locked, so each UPDATE has read
/// the row before the other wrote it.
#[tokio::test]
async fn of_two_edits_over_the_same_details_one_lands_and_one_is_a_conflict() {
    let Some((t, id)) = administered().await else { return };
    let mut held = t.pool.begin().await.unwrap();
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid() FROM lorehub.repositories WHERE id = $1 FOR UPDATE")
        .bind(&id[..])
        .fetch_one(&mut *held)
        .await
        .unwrap();
    let (a, b) = (set("a", &["a"]), set("b", &["b"]));
    let shown = never_set();
    let release = async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "WITH RECURSIVE w (pid) AS (
                     SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))
                     UNION SELECT s.pid FROM pg_stat_activity s JOIN w ON w.pid = ANY(pg_blocking_pids(s.pid)))
                 SELECT count(*) FROM w",
            )
            .bind(holder)
            .fetch_one(&t.pool)
            .await
            .unwrap();
            if waiting >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        held.commit().await.unwrap();
    };
    let edits = async {
        tokio::join!(
            edit(&t, "p1", &id, &a, &shown),
            edit(&t, "p1", &id, &b, &shown),
            release
        )
    };
    let (first, second, ()) = tokio::time::timeout(Duration::from_secs(30), edits)
        .await
        .expect("both edits wait on the held row, then answer");
    let (winner, lost) = match (first, second) {
        (Ok(()), lost) => (a, lost),
        (lost, Ok(())) => (b, lost),
        both => panic!("one edit must land: {both:?}"),
    };
    assert_refused(lost, Status::Conflict, DETAILS_CHANGED);
    assert_eq!(stored(&t, &id).await, winner);
}

/// `migrate` over the live host's table, in a throwaway database: the shared one is in use by
/// every other test.
#[tokio::test]
async fn migrate_adds_topics_to_an_older_table_and_keeps_its_rows() {
    let Some(pool) = test_pool().await else { return };
    let database: String = sqlx::query_scalar("SELECT 'lorehub_topics_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let run = |pool: PgPool, sql: String| async move {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();
    };
    run(pool.clone(), format!("CREATE DATABASE {database}")).await;
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(&database);
    let old = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .unwrap();
    let outcome = tokio::spawn(boot_over_a_table_without_topics(old.clone())).await;
    old.close().await;
    run(pool, format!("DROP DATABASE {database} WITH (FORCE)")).await;
    outcome.unwrap();
}

async fn boot_over_a_table_without_topics(pool: PgPool) {
    let boot = || async {
        let migrated = Lorehub::with_env(login_env())
            .migrate(&Context::with_db(pool.clone()))
            .await;
        migrated.unwrap();
    };
    let columns = || async {
        let columns: Vec<(String, String, Option<String>, String)> = sqlx::query_as(
            "SELECT column_name::text, data_type::text, column_default::text, is_nullable::text \
             FROM information_schema.columns WHERE table_schema = 'lorehub' AND table_name = 'repositories' ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        columns
    };
    let rows = || async {
        let rows: String = sqlx::query_scalar(
            "SELECT string_agg((to_jsonb(r) - 'topics')::text, ',' ORDER BY id) FROM lorehub.repositories r",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        rows
    };
    boot().await;
    let fresh = columns().await;
    for sql in [
        "ALTER TABLE lorehub.repositories DROP COLUMN topics",
        "INSERT INTO lorehub.repositories (id, name, registered_by, granted, description) VALUES \
         (decode(repeat('01', 16), 'hex'), 'games/one', 'p1', true, 'kept'), \
         (decode(repeat('02', 16), 'hex'), 'games/two', 'p2', false, NULL)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let before = rows().await;

    boot().await;
    assert_eq!(columns().await, fresh, "the added column is the fresh table's");
    assert_eq!(rows().await, before, "no row changed");
    let topics: Vec<Vec<String>> = sqlx::query_scalar("SELECT topics FROM lorehub.repositories")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(topics, [Vec::<String>::new(), Vec::new()]);

    sqlx::query("UPDATE lorehub.repositories SET topics = '{rpg}' WHERE name = 'games/one'")
        .execute(&pool)
        .await
        .unwrap();
    boot().await;
    assert_eq!(
        (columns().await, rows().await),
        (fresh, before),
        "a second boot changes nothing"
    );
    let kept: Vec<String> = sqlx::query_scalar("SELECT topics FROM lorehub.repositories WHERE name = 'games/one'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, ["rpg"]);
}
