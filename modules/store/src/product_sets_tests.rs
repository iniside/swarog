use std::time::Duration;

use opsapi::{Error, Status};
use sqlx::types::Json;
use sqlx::{PgExecutor, PgPool};
use testdb::test_pool;

use super::{InForce, InForceJson, SetSaved, SetSettings, MAX_SET_NAME_BYTES, MAX_SET_PRODUCTS, MAX_SET_TEXT_BYTES};
use crate::tests::{decl, drop_database, id_of, own_database, service};
use crate::Service;

const BY: &str = "tester";
const NOBODY: &str = "00000000-0000-4000-8000-000000000000";

/// A set that is on, without a window.
pub(crate) fn settings(percent: i64, parts: &[&[&String]]) -> SetSettings {
    let owned = |part: &&[&String]| part.iter().map(|id| (*id).clone()).collect();
    SetSettings {
        name_pl: "Nóż i ostrzałka".into(),
        name_en: "Knife and sharpener".into(),
        text_pl: "Taniej razem".into(),
        text_en: "Cheaper together".into(),
        percent,
        starts_at: None,
        ends_at: None,
        parts: parts.iter().map(owned).collect(),
        active: true,
    }
}

pub(crate) async fn add(svc: &Service, settings: &SetSettings) -> String {
    match svc.save_product_set(None, settings, BY).await.unwrap() {
        SetSaved::Saved(id) => id,
        other => panic!("not saved: {other:?}"),
    }
}

/// What a cart of these products reads.
pub(crate) async fn sets_in_force(on: impl PgExecutor<'_>, products: &[String]) -> Result<InForce, Error> {
    let read: Json<InForceJson> = sqlx::query_scalar(concat!("SELECT ", in_force!()))
        .bind(products)
        .fetch_one(on)
        .await
        .unwrap();
    read.0.try_into()
}

async fn products(svc: &Service, pool: &PgPool, refs: &[&str]) -> Vec<String> {
    let decls = refs.iter().map(|r| decl(r, 1_000)).collect();
    svc.upsert_products("feed".into(), decls).await.unwrap();
    let mut ids = Vec::new();
    for r in refs {
        ids.push(id_of(pool, "feed", r).await);
    }
    ids
}

async fn stored(pool: &PgPool) -> Vec<(String, i32, i64)> {
    sqlx::query_as("SELECT id, percent, revision FROM store.product_sets ORDER BY created_at")
        .fetch_all(pool)
        .await
        .unwrap()
}

fn sorted(ids: &[&String]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|id| (*id).clone()).collect();
    ids.sort();
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_saves_of_one_state_the_second_is_refused() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let ids = products(&svc, &pool, &["knife", "sharpener", "board"]).await;
    let first = settings(10, &[&[&ids[0]], &[&ids[1]]]);
    let second = settings(20, &[&[&ids[0]], &[&ids[2]]]);
    let id = add(&svc, &first).await;
    for revision in [1, 2] {
        let (a, b) = tokio::join!(
            svc.save_product_set(Some((&id, revision)), &first, BY),
            svc.save_product_set(Some((&id, revision)), &second, BY)
        );
        let saved = SetSaved::Saved(id.clone());
        let (kept, other, refused) = match (a.unwrap(), b.unwrap()) {
            (a, b) if a == saved => (10, &ids[1], b),
            (a, b) if b == saved => (20, &ids[2], a),
            both => panic!("neither was saved: {both:?}"),
        };
        assert_eq!(refused, SetSaved::Stale(revision + 1));
        assert_eq!(stored(&pool).await, [(id.clone(), kept, revision as i64 + 1)]);
        let sets = sets_in_force(&pool, &ids).await.unwrap().sets;
        assert_eq!(sets[0].parts, [vec![ids[0].clone()], vec![other.clone()]]);
    }
    let e = svc.save_product_set(Some((NOBODY, 1)), &first, BY).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_setting_outside_its_rule_is_refused_by_the_module() {
    type Change = fn(&mut SetSettings);
    let cases: [(&str, Change); 15] = [
        ("name_pl", |s| s.name_pl = String::new()),
        ("name_en", |s| s.name_en = "n".repeat(MAX_SET_NAME_BYTES + 1)),
        ("text_pl", |s| s.text_pl = "a\nb".into()),
        ("text_en", |s| s.text_en = "t".repeat(MAX_SET_TEXT_BYTES + 1)),
        ("percent", |s| s.percent = 0),
        ("percent", |s| s.percent = 51),
        ("percent", |s| s.percent = (1 << 32) + 10),
        ("starts_at", |s| s.starts_at = Some("now".into())),
        ("ends_at", |s| s.ends_at = Some("2027-02-30T00:00:00Z".into())),
        ("parts", |s| s.parts.truncate(1)),
        ("parts", |s| s.parts = vec![vec![NOBODY.into()]; 6]),
        ("parts", |s| s.parts[1].clear()),
        ("parts", |s| s.parts[1] = vec!["sharpener".into()]),
        ("parts", |s| s.parts[1] = s.parts[0].clone()),
        ("parts", |s| s.parts[1] = vec![NOBODY.into(); MAX_SET_PRODUCTS]),
    ];
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let ids = products(&svc, &pool, &["a", "b", "c", "d", "e"]).await;
    let good = settings(10, &[&[&ids[0]], &[&ids[1]]]);
    assert!(good.problems().is_empty());
    for (field, change) in cases {
        let mut s = good.clone();
        change(&mut s);
        assert_eq!(s.problems().into_keys().collect::<Vec<_>>(), [field], "{s:?}");
        let e = svc.save_product_set(None, &s, BY).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{s:?}");
    }
    // The same instant in two zones.
    let empty = SetSettings {
        starts_at: Some("2027-01-01T01:00:00+01:00".into()),
        ends_at: Some("2027-01-01T00:00:00Z".into()),
        ..good.clone()
    };
    let unknown = settings(10, &[&[&ids[0]], &[&NOBODY.to_owned()]]);
    for bad in [&empty, &unknown] {
        let e = svc.save_product_set(None, bad, BY).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
    assert!(stored(&pool).await.is_empty(), "nothing was written");

    let every: Vec<[&String; 1]> = ids.iter().map(|id| [id]).collect();
    let every: Vec<&[&String]> = every.iter().map(|part| &part[..]).collect();
    let most = SetSettings {
        name_pl: "n".repeat(MAX_SET_NAME_BYTES),
        name_en: "n".repeat(MAX_SET_NAME_BYTES),
        text_pl: "t".repeat(MAX_SET_TEXT_BYTES),
        text_en: "t".repeat(MAX_SET_TEXT_BYTES),
        ends_at: Some("2027-01-01T00:00:00.000001Z".into()),
        starts_at: Some("2027-01-01T00:00:00Z".into()),
        ..settings(50, &every)
    };
    let id = add(&svc, &most).await;
    for bad in [&empty, &unknown] {
        let e = svc.save_product_set(Some((&id, 1)), bad, BY).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
    assert_eq!(stored(&pool).await, [(id, 50, 1)], "a refused edit changes nothing");
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_cart_gets_the_sets_in_force_it_may_have_whole_with_its_own_products() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let ids = products(&svc, &pool, &["knife", "long-knife", "sharpener", "board"]).await;
    let (knife, long, sharpener, board) = (&ids[0], &ids[1], &ids[2], &ids[3]);
    let both: &[&[&String]] = &[&[knife, long, knife], &[sharpener]];
    let good = settings(10, both);
    let id = add(&svc, &good).await;
    for (starts_at, ends_at, active) in [
        (None, Some("2020-01-01T00:00:00Z"), true),
        (Some("2999-01-01T00:00:00Z"), None, true),
        (None, None, false),
    ] {
        let other = SetSettings {
            starts_at: starts_at.map(Into::into),
            ends_at: ends_at.map(Into::into),
            active,
            ..good.clone()
        };
        add(&svc, &other).await;
    }
    let sets = |of: &[&String]| {
        let of: Vec<String> = of.iter().map(|id| (*id).clone()).collect();
        let pool = pool.clone();
        async move { sets_in_force(&pool, &of).await.unwrap().sets }
    };
    let whole = sets(&[knife, long, sharpener, board]).await;
    assert_eq!(whole.len(), 1, "one ended, one not started and one off: {whole:?}");
    assert_eq!((&whole[0].id, whole[0].percent), (&id, 10));
    assert_eq!((&whole[0].name_pl, &whole[0].name_en), (&good.name_pl, &good.name_en));
    assert_eq!(whole[0].parts, [sorted(&[knife, long]), sorted(&[sharpener])]);
    assert_eq!(
        sets(&[long, sharpener]).await[0].parts,
        [sorted(&[long]), sorted(&[sharpener])]
    );
    assert!(sets(&[knife, long, board]).await.is_empty(), "a part has no product");

    let moved = settings(25, &[&[sharpener, long], &[board], &[knife]]);
    svc.save_product_set(Some((&id, 1)), &moved, BY).await.unwrap();
    assert!(sets(&[knife, sharpener]).await.is_empty(), "it has three parts now");
    let now = sets(&[knife, long, sharpener, board]).await;
    assert_eq!(now[0].percent, 25);
    assert_eq!(
        now[0].parts,
        [sorted(&[sharpener, long]), sorted(&[board]), sorted(&[knife])]
    );
    let off = SetSettings { active: false, ..moved };
    svc.save_product_set(Some((&id, 2)), &off, BY).await.unwrap();
    assert!(sets(&[knife, long, sharpener, board]).await.is_empty());
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn the_window_is_judged_at_the_statement_not_at_the_start_of_its_transaction() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let ids = products(&svc, &pool, &["knife", "sharpener"]).await;
    add(&svc, &settings(10, &[&[&ids[0]], &[&ids[1]]])).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE store.product_sets SET ends_at = now() + interval '200 milliseconds'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(sets_in_force(&mut *tx, &ids).await.unwrap().sets.is_empty());
    tx.rollback().await.unwrap();
    assert_eq!(sets_in_force(&pool, &ids).await.unwrap().sets.len(), 1);
    drop_database(&shared, &database, pool).await;
}
