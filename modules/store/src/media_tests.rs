use std::sync::Arc;
use std::time::Duration;

use bus::{AnyTx, Delivery, TxHandler};
use opsapi::{Caller, Status};
use sqlx::{PgConnection, PgPool};
use storeapi::{CartLine, CatalogFeed, MAX_IMAGE_BYTES, MAX_MODEL_BYTES};
use testdb::test_pool;

use super::*;
use crate::conformance::{glb_base64_of, glb_of};
use crate::media_types::tests::{glb_with, jpeg_file, png_with, webp_file};
use crate::service::db_code;
use crate::sweep::{ReservationSweep, RESERVATIONS_SCHEDULE_NAME};
use crate::tests::{decl, id_of, service, unique, DB_LOCK};

const LINK_SQL: &str =
    "INSERT INTO store.product_media (product_id, position, sha256, kind) VALUES ($1, 0, $2, 'image')";

pub(crate) fn b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// A picture no other test and no earlier run uploads.
pub(crate) async fn fresh_file(svc: &Service) -> String {
    let png = png_with(unique("png-").as_bytes());
    svc.upload_media(b64(&png)).await.unwrap().sha256
}

pub(crate) async fn product(svc: &Service, pool: &PgPool) -> String {
    let r = unique("own-");
    svc.upsert_own_products(vec![decl(&r, 100)]).await.unwrap();
    id_of(pool, storeapi::SOURCE_OWN, &r).await
}

pub(crate) async fn idle_for(pool: &PgPool, sha256: &str, idle: &str) {
    sqlx::query("UPDATE store.media_files SET idle_since = now() - $2::interval WHERE sha256 = $1")
        .bind(sha256)
        .bind(idle)
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) async fn stored(pool: &PgPool, sha256: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM store.media_files WHERE sha256 = $1)")
        .bind(sha256)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// One fire of the store's schedule on `conn`, whose transaction the caller ends.
pub(crate) async fn fire(conn: &mut PgConnection) {
    let delivery = Delivery {
        event_id: "store:test",
        tx: AnyTx::new(conn),
    };
    let payload = serde_json::to_vec(&serde_json::json!({ "name": RESERVATIONS_SCHEDULE_NAME })).unwrap();
    ReservationSweep.call(delivery, payload).await.unwrap();
}

/// Sweeps until no file is past its grace period: one sweep deletes only the oldest batch, and the
/// shared test database may hold a backlog of older ones.
pub(crate) async fn sweep_all(pool: &PgPool) {
    let due =
        "SELECT EXISTS (SELECT 1 FROM store.media_files f WHERE f.idle_since < now() - make_interval(secs => $1) \
               AND NOT EXISTS (SELECT 1 FROM store.product_media m WHERE m.sha256 = f.sha256))";
    for _ in 0..10_000 {
        sweep(pool).await;
        let left: bool = sqlx::query_scalar(due)
            .bind(MEDIA_GRACE.as_secs_f64())
            .fetch_one(pool)
            .await
            .unwrap();
        if !left {
            return;
        }
    }
    panic!("files stay past their grace period");
}

pub(crate) async fn sweep(pool: &PgPool) {
    let mut tx = pool.begin().await.unwrap();
    fire(&mut tx).await;
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_upload_is_stored_under_its_own_hash_and_type() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let glb = glb_with(r#"{"asset":{"version":"2.0"}}"#);
    for (bytes, media_type) in [
        (png_with(b"abc"), MediaType::Png),
        (jpeg_file(), MediaType::Jpeg),
        (webp_file(), MediaType::Webp),
        (glb, MediaType::Glb),
    ] {
        let file = svc.upload_media(b64(&bytes)).await.unwrap();
        assert_eq!(file.media_type, media_type);
        let row: (String, Vec<u8>, String) = sqlx::query_as(
            "SELECT media_type, data, encode(sha256(data), 'hex') FROM store.media_files WHERE sha256 = $1",
        )
        .bind(&file.sha256)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row, (media_type.mime().to_owned(), bytes, file.sha256));
    }
}

#[tokio::test]
async fn refused_uploads_store_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM store.media_files")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = count().await;
    let outside = glb_with(r#"{"asset":{"version":"2.0"},"images":[{"uri":"a.png"}]}"#);
    let big = png_with(&vec![0; MAX_IMAGE_BYTES]);
    let png = b64(&png_with(b"abcd"));
    assert!(png.ends_with('='));
    for (name, data) in [
        ("empty", String::new()),
        ("svg", b64(b"<svg xmlns='http://www.w3.org/2000/svg'/>")),
        ("outside address", b64(&outside)),
        ("over the picture cap", b64(&big)),
        ("over the model cap", b64(&glb_of(MAX_MODEL_BYTES + 4))),
        ("not base64", "****".into()),
        ("base64 without its padding", png.trim_end_matches('=').to_owned()),
        ("base64 with a line break", format!("{png}\n")),
    ] {
        assert_eq!(
            svc.upload_media(data).await.unwrap_err().status,
            Status::Invalid,
            "{name}"
        );
    }
    assert_eq!(count().await, before);
}

#[tokio::test]
async fn base64_that_is_only_too_long_is_refused_before_it_is_decoded() {
    let pool = PgPool::connect_lazy("postgres://127.0.0.1:1/none").unwrap();
    let svc = Service::new(pool, Arc::new(bus::Bus::new()), None);
    let data = glb_base64_of(MAX_MEDIA_BASE64_BYTES + 1);
    assert_eq!(STANDARD.decode(&data).unwrap().len(), MAX_MODEL_BYTES + 4);
    let refused = svc.upload_media(data).await.unwrap_err();
    assert_eq!(refused.status, Status::Invalid);
    assert_eq!(
        refused.msg,
        format!("data must be at most {MAX_MEDIA_BASE64_BYTES} bytes of base64")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_largest_file_crosses_the_edge_in_one_call() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let data = b64(&glb_of(MAX_MODEL_BYTES));
    assert_eq!(data.len(), MAX_MEDIA_BASE64_BYTES);

    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    storerpc::catalog_feed_rpc::register_server(&mut server, svc);
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = lifecycle::Context::new();
    for factory in storerpc::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let feed = ctx
        .registry()
        .require::<dyn CatalogFeed>(storeapi::catalog_feed_rpc::REGISTRY_KEY);

    let file = feed.upload_media(data).await.unwrap();
    assert_eq!(file.media_type, MediaType::Glb);
    let bytes: i32 = sqlx::query_scalar("SELECT octet_length(data) FROM store.media_files WHERE sha256 = $1")
        .bind(&file.sha256)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(bytes as usize, MAX_MODEL_BYTES);
    running.close();
}

#[tokio::test]
async fn an_unlinked_file_goes_after_the_grace_period_and_a_linked_one_stays() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (young, old, linked) = (fresh_file(&svc).await, fresh_file(&svc).await, fresh_file(&svc).await);
    let id = product(&svc, &pool).await;
    sqlx::query(LINK_SQL)
        .bind(&id)
        .bind(&linked)
        .execute(&pool)
        .await
        .unwrap();
    idle_for(&pool, &young, "23 hours 59 minutes").await;
    idle_for(&pool, &old, "24 hours 1 minute").await;
    idle_for(&pool, &linked, "1 year").await;

    sweep_all(&pool).await;
    assert!(stored(&pool, &young).await);
    assert!(!stored(&pool, &old).await);
    assert!(stored(&pool, &linked).await);
}

#[tokio::test]
async fn a_repeated_upload_answers_the_same_and_renews_the_grace_period() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let data = b64(&png_with(unique("png-").as_bytes()));
    let first = svc.upload_media(data.clone()).await.unwrap();
    idle_for(&pool, &first.sha256, "1 year").await;

    assert_eq!(svc.upload_media(data.clone()).await.unwrap(), first);
    sweep(&pool).await;
    assert!(stored(&pool, &first.sha256).await);

    idle_for(&pool, &first.sha256, "1 year").await;
    sweep(&pool).await;
    assert!(!stored(&pool, &first.sha256).await);
    assert_eq!(
        svc.upload_media(data).await.unwrap(),
        first,
        "a deleted file can come back"
    );
}

#[tokio::test]
async fn one_sweep_deletes_one_batch() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let mut files = Vec::new();
    for _ in 0..=MEDIA_SWEEP_BATCH {
        let file = fresh_file(&svc).await;
        idle_for(&pool, &file, "100 years").await;
        files.push(file);
    }
    for left in [1, 0] {
        sweep(&pool).await;
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM store.media_files WHERE sha256 = ANY ($1)")
            .bind(&files)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(kept, left);
    }
}

#[tokio::test]
async fn a_sweep_passes_over_a_file_whose_link_is_not_committed_yet() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (file, other) = (fresh_file(&svc).await, fresh_file(&svc).await);
    let id = product(&svc, &pool).await;
    idle_for(&pool, &file, "1 year").await;
    idle_for(&pool, &other, "1 year").await;

    let mut linking = pool.begin().await.unwrap();
    sqlx::query(LINK_SQL)
        .bind(&id)
        .bind(&file)
        .execute(&mut *linking)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), sweep(&pool))
        .await
        .expect("the sweep does not wait for the link");
    linking.commit().await.unwrap();
    assert!(!stored(&pool, &other).await, "the locked file does not stop the batch");

    sweep(&pool).await;
    assert!(stored(&pool, &file).await);
}

#[tokio::test]
async fn a_link_that_loses_to_the_sweep_is_refused_by_its_foreign_key() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let file = fresh_file(&svc).await;
    let id = product(&svc, &pool).await;
    idle_for(&pool, &file, "1 year").await;

    let mut sweeping = pool.begin().await.unwrap();
    fire(&mut sweeping).await;
    let mut linking = pool.acquire().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *linking)
        .await
        .unwrap();
    let link = tokio::spawn({
        let file = file.clone();
        async move { sqlx::query(LINK_SQL).bind(id).bind(file).execute(&mut *linking).await }
    });
    let waiting = async {
        while !sqlx::query_scalar::<_, bool>("SELECT cardinality(pg_blocking_pids($1)) > 0")
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("the link waits for the sweep");
    sweeping.commit().await.unwrap();

    let refused = link.await.unwrap().unwrap_err();
    assert_eq!(
        db_code(&refused),
        Some(("23503".into(), Some("product_media_file_fkey".into())))
    );
    assert!(!stored(&pool, &file).await);
}

#[tokio::test]
async fn a_failing_media_sweep_leaves_the_reservation_cleanup_committed() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let file = fresh_file(&svc).await;
    idle_for(&pool, &file, "1 year").await;
    let r = unique("own-");
    svc.upsert_own_products(vec![decl(&r, 100)]).await.unwrap();
    svc.set_own_level(r.clone(), 1).await.unwrap();
    let line = CartLine {
        product_id: id_of(&pool, storeapi::SOURCE_OWN, &r).await,
        quantity: 1,
        extras: Vec::new(),
    };
    let hold = unique("hold-");
    let mut conn = pool.acquire().await.unwrap();
    svc.reserve_on(&mut conn, &hold, &[line], Duration::from_secs(600))
        .await
        .unwrap();
    drop(conn);
    sqlx::query("UPDATE store.reservations SET expires_at = now() - interval '1 second' WHERE hold_id = $1")
        .bind(&hold)
        .execute(&pool)
        .await
        .unwrap();

    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(
        "CREATE FUNCTION store.test_refuse_delete() RETURNS trigger LANGUAGE plpgsql \
           AS $$ BEGIN RAISE EXCEPTION 'media is broken'; END $$; \
         CREATE TRIGGER test_refuse_delete BEFORE DELETE ON store.media_files \
           FOR EACH ROW EXECUTE FUNCTION store.test_refuse_delete()",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    fire(&mut tx).await;
    sqlx::raw_sql("DROP FUNCTION store.test_refuse_delete() CASCADE")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM store.reservations WHERE hold_id = $1")
        .bind(&hold)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert!(stored(&pool, &file).await, "the media sweep did fail");
}

/// The sweep runs in a schema of its own, where `product_media` is a view that holds its reader
/// until the test lets go of an advisory lock: the first statement has its snapshot, the link
/// commits, and only then does the statement lock the files.
#[tokio::test]
async fn a_link_committed_after_the_sweep_began_keeps_its_file_and_the_batch_goes_on() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let schema = unique("store_media_test_");
    let key = i64::from_str_radix(&schema[schema.len() - 12..], 16).unwrap();
    let run = |sql: String| {
        let pool = pool.clone();
        async move { sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap() }
    };
    let tables = MEDIA_TABLES_DDL.replace("store.", &format!("{schema}."));
    let function = MEDIA_FUNCTIONS_DDL.replace("store.", &format!("{schema}."));
    run(format!(
        "CREATE SCHEMA {schema}; CREATE TABLE {schema}.products (id text PRIMARY KEY); {tables} \
         ALTER TABLE {schema}.product_media RENAME TO links; \
         CREATE FUNCTION {schema}.gate() RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$ BEGIN \
           WHILE NOT pg_try_advisory_xact_lock_shared({key}) LOOP PERFORM pg_sleep(0.01); END LOOP; \
           RETURN true; END $$; \
         CREATE VIEW {schema}.product_media AS \
           WITH gate AS MATERIALIZED (SELECT {schema}.gate() AS open) \
           SELECT l.* FROM gate, {schema}.links l WHERE gate.open; \
         {function} \
         INSERT INTO {schema}.products VALUES ('p'); \
         INSERT INTO {schema}.media_files (sha256, media_type, data, idle_since) \
         SELECT repeat(d, 64), 'image/png', '', now() - interval '1 year' FROM unnest('{{a,b}}'::text[]) d"
    ))
    .await;

    let mut holder = pool.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(key)
        .execute(&mut *holder)
        .await
        .unwrap();
    let mut sweeping = pool.acquire().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *sweeping)
        .await
        .unwrap();
    let sql = format!("SELECT deleted, failure FROM {schema}.sweep_media(86400, 16)");
    let swept = tokio::spawn(async move {
        sqlx::query_as::<_, (i64, Option<String>)>(sqlx::AssertSqlSafe(sql))
            .fetch_one(&mut *sweeping)
            .await
    });
    let at_the_gate = async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1 AND wait_event = 'PgSleep')",
        )
        .bind(pid)
        .fetch_one(&pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let reached = tokio::time::timeout(Duration::from_secs(10), at_the_gate).await;
    run(format!(
        "INSERT INTO {schema}.links (product_id, position, sha256, kind) VALUES ('p', 0, repeat('a', 64), 'image')"
    ))
    .await;
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(key)
        .execute(&mut *holder)
        .await
        .unwrap();
    let swept = swept.await.unwrap().unwrap();
    let kept: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT left(sha256, 1) FROM {schema}.media_files"
    )))
    .fetch_all(&pool)
    .await
    .unwrap();
    run(format!("DROP SCHEMA {schema} CASCADE")).await;

    reached.expect("the sweep's first statement waits at the gate");
    assert_eq!(swept, (1, None), "the unlinked file of the batch is deleted");
    assert_eq!(kept, ["a"]);
}
