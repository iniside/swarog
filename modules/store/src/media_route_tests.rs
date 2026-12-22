use axum::http::Request;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use storeapi::MAX_MODEL_BYTES;
use testdb::test_pool;
use tower::ServiceExt as _;

use super::*;
use crate::conformance::glb_of;
use crate::media_types::tests::{glb_with, jpeg_file, png_with, webp_file};
use crate::tests::{service, unique, DB_LOCK};

const ONE_MODEL: Limits = Limits {
    models: MAX_MODEL_BYTES,
    pictures: 8 * PERMIT_BYTES,
    wait: Duration::from_millis(200),
    send: Duration::from_secs(60),
};

async fn put(svc: &Service, bytes: &[u8]) -> String {
    svc.upload_media(STANDARD.encode(bytes)).await.unwrap().sha256
}

async fn send(app: &Router, method: &str, path: &str, headers: &[(&str, &str)]) -> Response {
    let mut req = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
}

async fn fetch(app: &Router, sha256: &str) -> Response {
    send(app, "GET", &format!("{PREFIX}{sha256}"), &[]).await
}

async fn bytes(resp: Response) -> Result<Bytes, axum::Error> {
    axum::body::to_bytes(resp.into_body(), usize::MAX).await
}

fn head<'a>(resp: &'a Response, name: &str) -> &'a str {
    resp.headers().get(name).map_or("", |v| v.to_str().unwrap())
}

#[track_caller]
fn assert_never_a_page(resp: &Response) {
    assert_eq!(head(resp, "x-content-type-options"), "nosniff");
    assert_eq!(head(resp, "content-security-policy"), CSP);
}

#[track_caller]
fn assert_uncached(resp: &Response, status: StatusCode) {
    assert_eq!(resp.status(), status);
    assert_eq!(head(resp, "cache-control"), "no-store");
    assert_eq!(head(resp, "etag"), "");
    assert_never_a_page(resp);
}

/// A service whose database cannot be reached: any read of it fails.
fn no_database() -> Arc<Service> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy("postgres://127.0.0.1:1/none")
        .unwrap();
    Arc::new(Service::new(pool, Arc::new(bus::Bus::new()), None))
}

#[tokio::test]
async fn a_file_is_answered_whole_under_the_type_the_store_recognised() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let app = router(svc.clone());
    for (file, mime) in [
        (png_with(b"<script>alert(1)</script>"), "image/png"),
        (jpeg_file(), "image/jpeg"),
        (webp_file(), "image/webp"),
        (glb_with(r#"{"asset":{"version":"2.0"}}"#), "model/gltf-binary"),
        (glb_of(MAX_MODEL_BYTES), "model/gltf-binary"),
    ] {
        let sha256 = put(&svc, &file).await;
        let path = format!("{PREFIX}{sha256}");
        let asked = [("accept", "text/html"), ("content-type", "text/html")];
        for method in ["GET", "HEAD"] {
            let resp = send(&app, method, &path, &asked).await;
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(head(&resp, "content-type"), mime);
            assert_eq!(head(&resp, "content-length"), file.len().to_string());
            assert_eq!(head(&resp, "etag"), format!("\"{sha256}\""));
            assert_eq!(head(&resp, "cache-control"), "public, max-age=31536000, immutable");
            assert_never_a_page(&resp);
            let body = bytes(resp).await.unwrap();
            assert!(
                body == if method == "GET" { file.as_slice() } else { b"" },
                "{method} {mime}"
            );
        }
    }
}

#[tokio::test]
async fn if_none_match_answers_304_only_when_it_names_the_file() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let app = router(svc.clone());
    let sha256 = put(&svc, &png_with(b"conditional")).await;
    let path = format!("{PREFIX}{sha256}");
    for (tags, status) in [
        (format!("\"{sha256}\""), StatusCode::NOT_MODIFIED),
        (format!("W/\"{sha256}\""), StatusCode::NOT_MODIFIED),
        (format!("\"other\", W/\"{sha256}\" ,\"more\""), StatusCode::NOT_MODIFIED),
        ("*".to_owned(), StatusCode::NOT_MODIFIED),
        ("\"other\"".to_owned(), StatusCode::OK),
        (sha256.clone(), StatusCode::OK),
        (format!("\"x{sha256}\""), StatusCode::OK),
    ] {
        for method in ["GET", "HEAD"] {
            let resp = send(&app, method, &path, &[("if-none-match", &tags)]).await;
            assert_eq!(resp.status(), status, "{method} {tags}");
            assert_eq!(head(&resp, "etag"), format!("\"{sha256}\""));
            assert_eq!(head(&resp, "cache-control"), IMMUTABLE);
            assert_never_a_page(&resp);
            let empty = bytes(resp).await.unwrap().is_empty();
            assert_eq!(empty, status == StatusCode::NOT_MODIFIED || method == "HEAD");
        }
    }
    let unknown = format!("{PREFIX}{}", "0".repeat(64));
    let resp = send(&app, "GET", &unknown, &[("if-none-match", "*")]).await;
    assert_uncached(&resp, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_unknown_hash_is_an_uncached_404() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let app = router(service(&pool).await);
    let unknown = format!("{PREFIX}{}", "0".repeat(64));
    for method in ["GET", "HEAD"] {
        assert_uncached(&send(&app, method, &unknown, &[]).await, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn any_other_spelling_is_a_404_without_a_database_read() {
    let app = router(no_database());
    let good = "ab".repeat(32);
    // The control: with this database a well-formed hash cannot be answered.
    assert_uncached(&fetch(&app, &good).await, StatusCode::INTERNAL_SERVER_ERROR);
    for bad in [
        good.to_uppercase(),
        good[1..].to_owned(),
        format!("{good}a"),
        format!("g{}", &good[1..]),
        format!("%61{}", &good[1..]),
        format!("{good}.png"),
        "%2e%2e%2fpay".to_owned(),
    ] {
        assert_uncached(&fetch(&app, &bad).await, StatusCode::NOT_FOUND);
    }
    for path in ["/store/media", "/store/media/", "/store/media/a/b"] {
        assert_eq!(
            send(&app, "GET", path, &[]).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let posted = send(&app, "POST", &format!("{PREFIX}{good}"), &[]).await;
    assert_eq!(posted.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn a_row_of_a_type_the_store_never_writes_is_not_served() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let app = router(service(&pool).await);
    let run = |sql: &'static str, pool: PgPool| async move {
        sqlx::query(sql).bind("f".repeat(64)).execute(&pool).await.unwrap();
    };
    run(
        "INSERT INTO store.media_files (sha256, media_type, data) VALUES ($1, 'text/html', '<p>') ON CONFLICT DO NOTHING",
        pool.clone(),
    )
    .await;
    let resp = fetch(&app, &"f".repeat(64)).await;
    run("DELETE FROM store.media_files WHERE sha256 = $1", pool).await;
    assert_uncached(&resp, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!head(&resp, "content-type").contains("html"));
}

#[tokio::test]
async fn models_over_their_share_are_refused_while_pictures_are_served() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let app = router_with(svc.clone(), ONE_MODEL);
    let model = put(&svc, &glb_of(MAX_MODEL_BYTES)).await;
    let small_model = put(&svc, &glb_with(r#"{"asset":{"version":"2.0"}}"#)).await;
    let picture = put(&svc, &png_with(unique("p").as_bytes())).await;

    let unread = fetch(&app, &model).await;
    assert_eq!(unread.status(), StatusCode::OK);
    let refused = fetch(&app, &small_model).await;
    assert_uncached(&refused, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(head(&refused, "retry-after"), "2");
    let served = fetch(&app, &picture).await;
    assert_eq!(served.status(), StatusCode::OK);
    assert!(!bytes(served).await.unwrap().is_empty());
    // Answers without bytes take no share.
    let path = format!("{PREFIX}{model}");
    assert_eq!(send(&app, "HEAD", &path, &[]).await.status(), StatusCode::OK);
    let cached = send(&app, "GET", &path, &[("if-none-match", "*")]).await;
    assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);

    drop(unread);
    let whole = bytes(fetch(&app, &model).await).await.unwrap();
    assert_eq!(whole.len(), MAX_MODEL_BYTES);
}

#[tokio::test]
async fn a_picture_takes_the_share_of_its_own_size() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let app = router_with(svc.clone(), ONE_MODEL);
    let picture = put(&svc, &png_with(unique("p").as_bytes())).await;
    let mut unread = Vec::new();
    for _ in 0..ONE_MODEL.pictures / PERMIT_BYTES {
        let resp = fetch(&app, &picture).await;
        assert_eq!(resp.status(), StatusCode::OK);
        unread.push(resp);
    }
    assert_uncached(&fetch(&app, &picture).await, StatusCode::SERVICE_UNAVAILABLE);
    unread.pop();
    assert_eq!(fetch(&app, &picture).await.status(), StatusCode::OK);
}

pub(crate) fn pool_of(max: u32, like: &PgPool) -> PgPool {
    PgPoolOptions::new()
        .max_connections(max)
        .acquire_timeout(Duration::from_secs(2))
        .connect_lazy_with((*like.connect_options()).clone())
}

#[tokio::test]
async fn reads_leave_a_connection_of_the_pool_free() {
    let Some(pool) = test_pool().await else { return };
    for (max, reads) in [(1, 1), (2, 1), (3, 2), (5, 4), (20, 4)] {
        assert_eq!(share_of(&pool_of(max, &pool), MAX_READS), reads, "a pool of {max}");
    }
}

/// The split fleet gives store-svc a pool of 2. The table lock holds every read of a file on its
/// connection, and the files are far under the memory limits.
#[tokio::test(flavor = "multi_thread")]
async fn stuck_media_reads_leave_a_pool_of_two_a_connection_for_other_work() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let picture = put(&*service(&pool).await, &png_with(unique("p").as_bytes())).await;
    let small = pool_of(2, &pool);
    let app = router(Arc::new(Service::new(small.clone(), Arc::new(bus::Bus::new()), None)));

    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE store.media_files IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let fetches: Vec<_> = (0..4)
        .map(|_| {
            let (app, picture) = (app.clone(), picture.clone());
            tokio::spawn(async move { fetch(&app, &picture).await.status() })
        })
        .collect();
    let waiting = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_locks WHERE NOT granted AND relation = 'store.media_files'::regclass",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let give_up = Instant::now() + Duration::from_secs(3);
    while waiting().await == 0 {
        assert!(Instant::now() < give_up, "no read reached the lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let other = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&small).await;
    let stuck = waiting().await;
    lock.rollback().await.unwrap();

    assert_eq!(other.expect("another query gets a connection"), 1);
    assert_eq!(stuck, 1);
    for fetched in fetches {
        assert_eq!(fetched.await.unwrap(), StatusCode::OK);
    }
}

#[tokio::test]
async fn a_client_that_stops_reading_loses_the_file_and_frees_its_share() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let limits = Limits {
        wait: Duration::from_secs(10),
        send: Duration::from_millis(300),
        ..ONE_MODEL
    };
    let app = router_with(svc.clone(), limits);
    let model = put(&svc, &glb_of(MAX_MODEL_BYTES)).await;
    let stalled = fetch(&app, &model).await;
    let next = fetch(&app, &model).await;
    assert_eq!(next.status(), StatusCode::OK);
    assert!(bytes(stalled).await.is_err(), "a cut file must not look complete");
}
