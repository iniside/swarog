use std::sync::Arc;
use std::time::Duration;

use opsapi::Status;
use sqlx::{PgConnection, PgPool};
use storeapi::{LocalText, MediaType};
use testdb::test_pool;

use super::*;
use crate::families_tests::both;
use crate::media::tests::{b64, fire, fresh_file, idle_for, stored, sweep, sweep_all};
use crate::media_types::tests::{glb_with, jpeg_file, png_with, webp_file};
use crate::tests::{decl, id_of, service, unique, DB_LOCK};

const WAIT: Duration = Duration::from_secs(10);

/// (position, hash, kind, alt in Polish, alt in English)
type Link = (i32, String, String, Option<String>, Option<String>);

fn entry(sha256: &str) -> MediaDecl {
    MediaDecl {
        sha256: sha256.into(),
        alt: LocalText::default(),
    }
}

fn entries<S: AsRef<str>>(files: &[S]) -> Vec<MediaDecl> {
    files.iter().map(|f| entry(f.as_ref())).collect()
}

/// A new source with one product per reference.
async fn source_with(svc: &Service, refs: &[&str]) -> String {
    let source = unique("m");
    let decls = refs.iter().map(|r| decl(r, 100)).collect();
    svc.upsert_products(source.clone(), decls).await.unwrap();
    source
}

/// Fresh files in hash order.
async fn files(svc: &Service, n: usize) -> Vec<String> {
    let mut out = Vec::new();
    for _ in 0..n {
        out.push(fresh_file(svc).await);
    }
    out.sort();
    out
}

async fn model(svc: &Service) -> String {
    let glb = glb_with(&format!(r#"{{"asset":{{"version":"2.0"}},"x":"{}"}}"#, unique("glb-")));
    svc.upload_media(b64(&glb)).await.unwrap().sha256
}

async fn put<S: AsRef<str>>(svc: &Service, source: &str, r: &str, files: &[S]) {
    let outcome = svc
        .replace_media(source.into(), r.into(), entries(files))
        .await
        .unwrap();
    assert_eq!(outcome, MediaListOutcome::Replaced);
}

async fn links(pool: &PgPool, source: &str, r: &str) -> Vec<Link> {
    sqlx::query_as(
        "SELECT m.position, m.sha256, m.kind, m.alt_pl, m.alt_en FROM store.product_media m \
           JOIN store.products p ON p.id = m.product_id \
          WHERE p.source = $1 AND p.external_ref = $2 ORDER BY m.position",
    )
    .bind(source)
    .bind(r)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn linked(pool: &PgPool, source: &str, r: &str) -> Vec<String> {
    links(pool, source, r).await.into_iter().map(|l| l.1).collect()
}

/// Whether the file's grace period began within the last hour.
async fn just_idle(pool: &PgPool, sha256: &str) -> bool {
    sqlx::query_scalar("SELECT idle_since > now() - interval '1 hour' FROM store.media_files WHERE sha256 = $1")
        .bind(sha256)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn pid(conn: &mut PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// Returns once another session waits for a lock the session `holder` has.
async fn someone_waits_for(pool: &PgPool, holder: i32) {
    let waiting = async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid)))",
        )
        .bind(holder)
        .fetch_one(pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(WAIT, waiting)
        .await
        .expect("the call waits for the lock");
}

fn spawn_put(
    svc: &Arc<Service>,
    source: &str,
    r: &str,
    media: Vec<MediaDecl>,
) -> tokio::task::JoinHandle<Result<MediaListOutcome, Error>> {
    let (svc, source, r) = (svc.clone(), source.to_owned(), r.to_owned());
    tokio::spawn(async move { svc.replace_media(source, r, media).await })
}

#[tokio::test]
async fn a_list_replaces_the_earlier_one_whole() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, 4).await;
    let first = vec![
        MediaDecl {
            sha256: f[2].clone(),
            alt: both("Front"),
        },
        entry(&f[0]),
        entry(&f[1]),
    ];
    let outcome = svc.replace_media(source.clone(), "a".into(), first).await.unwrap();
    assert_eq!(outcome, MediaListOutcome::Replaced);
    let front = Some("Front".to_owned());
    let image = |at: i32, sha: &str, pl: &Option<String>, en: &Option<String>| {
        (at, sha.to_owned(), "image".to_owned(), pl.clone(), en.clone())
    };
    assert_eq!(
        links(&pool, &source, "a").await,
        [
            image(0, &f[2], &front, &front),
            image(1, &f[0], &None, &None),
            image(2, &f[1], &None, &None)
        ]
    );

    let shorter = vec![
        entry(&f[3]),
        MediaDecl {
            sha256: f[2].clone(),
            alt: LocalText {
                pl: Some("Przód".into()),
                en: None,
            },
        },
    ];
    let _ = svc.replace_media(source.clone(), "a".into(), shorter).await.unwrap();
    assert_eq!(
        links(&pool, &source, "a").await,
        [
            image(0, &f[3], &None, &None),
            image(1, &f[2], &Some("Przód".into()), &None)
        ]
    );

    put::<&str>(&svc, &source, "a", &[]).await;
    assert!(links(&pool, &source, "a").await.is_empty());
    put::<&str>(&svc, &source, "a", &[]).await;
}

#[tokio::test]
async fn a_repeated_list_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, 2).await;
    put(&svc, &source, "a", &f).await;
    idle_for(&pool, &f[0], "1 year").await;
    let versions = || async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT m.ctid::text, f.ctid::text FROM store.product_media m JOIN store.media_files f USING (sha256) \
              WHERE m.sha256 = ANY ($1) ORDER BY m.position",
        )
        .bind(&f)
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = versions().await;
    put(&svc, &source, "a", &f).await;
    assert_eq!(versions().await, before);
}

#[tokio::test]
async fn missing_files_are_all_named_and_nothing_changes() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, 2).await;
    put(&svc, &source, "a", &f[..1]).await;
    idle_for(&pool, &f[0], "1 year").await;
    let before = links(&pool, &source, "a").await;

    let png = png_with(unique("late-").as_bytes());
    let digest = ring::digest::digest(&ring::digest::SHA256, &png);
    let late: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let unknown = "f".repeat(64);
    let list = [&unknown, &f[1], &late];
    let outcome = svc
        .replace_media(source.clone(), "a".into(), entries(&list))
        .await
        .unwrap();
    assert_eq!(outcome, MediaListOutcome::Missing(vec![unknown.clone(), late.clone()]));
    assert_eq!(links(&pool, &source, "a").await, before);
    assert!(!just_idle(&pool, &f[0]).await);

    svc.upload_media(b64(&png)).await.unwrap();
    put(&svc, &source, "a", &list[1..]).await;
    assert_eq!(linked(&pool, &source, "a").await, [f[1].clone(), late]);
}

#[tokio::test]
async fn refused_lists_change_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, MAX_PRODUCT_IMAGES + 1).await;
    let (one, two) = (model(&svc).await, model(&svc).await);
    let mut full: Vec<&String> = f[..MAX_PRODUCT_IMAGES].iter().collect();
    full.push(&one);
    put(&svc, &source, "a", &full).await;
    for sha256 in &full {
        idle_for(&pool, sha256, "1 year").await;
    }
    let before = links(&pool, &source, "a").await;
    assert_eq!(before.len(), MAX_PRODUCT_IMAGES + MAX_PRODUCT_MODELS);

    let alt = |text: &str| {
        let polish = MediaDecl {
            alt: LocalText {
                pl: Some(text.into()),
                en: None,
            },
            ..entry(&f[0])
        };
        let english = MediaDecl {
            alt: LocalText {
                pl: None,
                en: Some(text.into()),
            },
            ..entry(&f[0])
        };
        [vec![polish], vec![english]]
    };
    let mut full_and_unknown = entries(&f[..MAX_PRODUCT_IMAGES]);
    full_and_unknown.push(entry(&"f".repeat(64)));
    let mut over = entries(&full);
    over.push(entry(&two));
    let mut refused = vec![
        ("a picture too many", entries(&f)),
        ("two models", entries(&[&one, &two])),
        ("more than any list holds", over),
        ("a repeated file", entries(&[&f[0], &f[1], &f[0]])),
        ("a short hash", entries(&[&f[0][1..]])),
        ("an upper-case hash", entries(&["A".repeat(64)])),
    ];
    for text in ["", "a\nb", "a\0b", &"a".repeat(MAX_MEDIA_ALT_BYTES + 1)] {
        refused.extend(alt(text).map(|list| ("an alt text", list)));
    }
    for (name, list) in refused {
        let e = svc.replace_media(source.clone(), "a".into(), list).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{name}");
    }
    for own in [storeapi::SOURCE_OWN, storeapi::SOURCE_VIRTUAL, ""] {
        let e = svc.replace_media(own.into(), "a".into(), Vec::new()).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "source {own:?}");
    }
    let other = source_with(&svc, &["b"]).await;
    for (source, r) in [(&source, "b"), (&other, "a")] {
        for list in [Vec::new(), entries(&f[..1]), entries(&["f".repeat(64)])] {
            let e = svc.replace_media(source.clone(), r.into(), list).await.unwrap_err();
            assert_eq!(e.status, Status::NotFound);
        }
    }
    let outcome = svc
        .replace_media(source.clone(), "a".into(), full_and_unknown)
        .await
        .unwrap();
    assert_eq!(outcome, MediaListOutcome::Missing(vec!["f".repeat(64)]));

    assert_eq!(links(&pool, &source, "a").await, before);
    for sha256 in &full {
        assert!(!just_idle(&pool, sha256).await);
    }
    for list in alt(&"a".repeat(MAX_MEDIA_ALT_BYTES)) {
        let outcome = svc.replace_media(source.clone(), "a".into(), list).await.unwrap();
        assert_eq!(outcome, MediaListOutcome::Replaced);
    }
}

#[tokio::test]
async fn the_kind_is_that_of_the_stored_type() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let glb = glb_with(r#"{"asset":{"version":"2.0"}}"#);
    let (mut list, mut want) = (Vec::new(), Vec::new());
    for (bytes, media_type, kind) in [
        (glb, MediaType::Glb, "model"),
        (png_with(b"abc"), MediaType::Png, "image"),
        (jpeg_file(), MediaType::Jpeg, "image"),
        (webp_file(), MediaType::Webp, "image"),
    ] {
        let file = svc.upload_media(b64(&bytes)).await.unwrap();
        assert_eq!(file.media_type, media_type);
        list.push(file.sha256);
        want.push(kind.to_owned());
    }
    put(&svc, &source, "a", &list).await;
    let kinds: Vec<String> = links(&pool, &source, "a").await.into_iter().map(|l| l.2).collect();
    assert_eq!(kinds, want);
}

#[tokio::test]
async fn a_retired_product_keeps_its_list_and_takes_a_new_one() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, 2).await;
    put(&svc, &source, "a", &f[..1]).await;
    svc.retire(source.clone(), "a".into()).await.unwrap();
    assert_eq!(linked(&pool, &source, "a").await, f[..1]);

    put(&svc, &source, "a", &f[1..]).await;
    svc.upsert_products(source.clone(), vec![decl("a", 100)]).await.unwrap();
    let id = id_of(&pool, &source, "a").await;
    let family = svc.get_family(id).await.unwrap();
    assert_eq!(family.variants[0].media[0].path, crate::media_route::path_of(&f[1]));
}

#[tokio::test]
async fn a_file_two_products_share_goes_a_grace_period_after_the_last_unlink() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a", "b"]).await;
    let f = files(&svc, 1).await;
    put(&svc, &source, "a", &f).await;
    put(&svc, &source, "b", &f).await;

    idle_for(&pool, &f[0], "1 year").await;
    put::<&str>(&svc, &source, "a", &[]).await;
    assert!(just_idle(&pool, &f[0]).await, "also while another product links it");
    assert_eq!(linked(&pool, &source, "b").await, f);
    idle_for(&pool, &f[0], "1 year").await;
    sweep(&pool).await;
    assert!(stored(&pool, &f[0]).await);

    put::<&str>(&svc, &source, "b", &[]).await;
    sweep(&pool).await;
    assert!(stored(&pool, &f[0]).await, "the grace period starts at the unlink");
    idle_for(&pool, &f[0], "24 hours 1 minute").await;
    sweep_all(&pool).await;
    assert!(!stored(&pool, &f[0]).await);
}

#[tokio::test]
async fn a_sweep_during_a_replace_call_deletes_neither_its_new_nor_its_former_files() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, 3).await;
    put(&svc, &source, "a", &f[..1]).await;
    for sha256 in &f {
        idle_for(&pool, sha256, "1 year").await;
    }

    let mut replacing = pool.begin().await.unwrap();
    let outcome = replace_on(&mut *replacing, &source, "a", &entries(&f[1..2]))
        .await
        .unwrap();
    assert_eq!(outcome, MediaListOutcome::Replaced);
    tokio::time::timeout(WAIT, sweep(&pool))
        .await
        .expect("the sweep does not wait for the call");
    replacing.commit().await.unwrap();
    sweep(&pool).await;
    assert!(stored(&pool, &f[0]).await, "its grace period has just started");
    assert!(stored(&pool, &f[1]).await);
    assert!(!stored(&pool, &f[2]).await, "a file of nobody's goes");
}

#[tokio::test]
async fn a_file_the_running_sweep_deletes_is_answered_as_missing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, 3).await;
    put(&svc, &source, "a", &f[..1]).await;
    idle_for(&pool, &f[1], "1 year").await;

    let mut sweeping = pool.begin().await.unwrap();
    let holder = pid(&mut sweeping).await;
    fire(&mut sweeping).await;
    let call = spawn_put(&svc, &source, "a", entries(&f[1..]));
    someone_waits_for(&pool, holder).await;
    sweeping.commit().await.unwrap();

    let outcome = call.await.unwrap().unwrap();
    assert_eq!(outcome, MediaListOutcome::Missing(vec![f[1].clone()]));
    assert_eq!(linked(&pool, &source, "a").await, f[..1]);
}

#[tokio::test]
async fn two_calls_for_one_product_leave_one_whole_list() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, 3).await;
    idle_for(&pool, &f[1], "1 year").await;

    let mut first = pool.begin().await.unwrap();
    let holder = pid(&mut first).await;
    let _ = replace_on(&mut *first, &source, "a", &entries(&f[..2])).await.unwrap();
    let second = spawn_put(&svc, &source, "a", entries(&f[2..]));
    someone_waits_for(&pool, holder).await;
    first.commit().await.unwrap();

    assert_eq!(second.await.unwrap().unwrap(), MediaListOutcome::Replaced);
    assert_eq!(linked(&pool, &source, "a").await, f[2..]);
    assert!(
        just_idle(&pool, &f[1]).await,
        "the second call unlinked what the first linked"
    );
}

/// While the call waits for its lowest file, its highest one is still free: a call that locked in
/// list order would hold it and could wait in a circle with another one.
#[tokio::test]
async fn former_files_are_locked_in_hash_order() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let f = files(&svc, 4).await;
    let descending: Vec<&String> = f.iter().rev().collect();
    put(&svc, &source, "a", &descending).await;

    let lock = "SELECT 1 FROM store.media_files WHERE sha256 = $1 FOR NO KEY UPDATE NOWAIT";
    let mut lowest = pool.begin().await.unwrap();
    let holder = pid(&mut lowest).await;
    sqlx::query(lock).bind(&f[0]).execute(&mut *lowest).await.unwrap();
    let call = spawn_put(&svc, &source, "a", Vec::new());
    someone_waits_for(&pool, holder).await;
    let highest = sqlx::query(lock).bind(&f[3]).execute(&pool).await;
    lowest.commit().await.unwrap();
    assert_eq!(call.await.unwrap().unwrap(), MediaListOutcome::Replaced);
    highest.expect("the highest file is not locked yet");
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_that_swap_shared_files_do_not_deadlock() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a", "b"]).await;
    let f = files(&svc, 8).await;
    let up = |r: std::ops::Range<usize>| entries(&f[r]);
    let down = |r: std::ops::Range<usize>| entries(&f[r].iter().rev().collect::<Vec<_>>());
    for _ in 0..40 {
        for (a, b) in [(up(0..8), down(0..8)), (up(0..4), down(4..8)), (down(4..8), up(0..4))] {
            let calls = [spawn_put(&svc, &source, "a", a), spawn_put(&svc, &source, "b", b)];
            for call in calls {
                assert_eq!(call.await.unwrap().unwrap(), MediaListOutcome::Replaced);
            }
        }
    }
    assert_eq!(
        linked(&pool, &source, "a").await,
        f[4..].iter().rev().cloned().collect::<Vec<_>>()
    );
    assert_eq!(linked(&pool, &source, "b").await, f[..4]);
}
