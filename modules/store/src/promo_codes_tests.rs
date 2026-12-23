use opsapi::Status;
use sqlx::PgPool;
use storeapi::{ProductDecl, ProductGroup, MAX_PRICE};
use testdb::test_pool;

use super::{code_of, CodeSaved, CodeSettings, MAX_CODE_PRODUCTS, MAX_CODE_USES};
use crate::promo_rule::SmallestSum;
use crate::tests::{decl, drop_database, id_of, own_database, service};
use crate::Service;

pub(crate) const BY: &str = "tester";

/// A code for every product and everybody, on, without a limit.
pub(crate) fn settings(percent: i64) -> CodeSettings {
    CodeSettings {
        percent,
        starts_at: None,
        ends_at: None,
        max_uses: None,
        once_per_account: false,
        smallest_sum: None,
        products: None,
        active: true,
    }
}

pub(crate) async fn add(svc: &Service, code: &str, settings: &CodeSettings) {
    let saved = svc.save_promo_code(code, None, settings, BY).await.unwrap();
    assert_eq!(saved, CodeSaved::Saved);
}

async fn stored(pool: &PgPool) -> Vec<(String, i32, i64)> {
    sqlx::query_as("SELECT code, percent, revision FROM store.promo_codes ORDER BY code")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[test]
fn a_code_is_4_to_32_letters_digits_and_hyphens_whatever_their_case() {
    assert_eq!(code_of("Lato-2027").as_deref(), Some("LATO-2027"));
    assert_eq!(code_of("abcd").as_deref(), Some("ABCD"));
    assert_eq!(code_of(&"z".repeat(32)), Some("Z".repeat(32)));
    for bad in [
        "",
        "abc",
        &"a".repeat(33),
        "LATO 27",
        " LATO",
        "LATO_27",
        "ŻÓŁĆ",
        "LATO\n",
    ] {
        assert_eq!(code_of(bad), None, "{bad:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_is_added_once_and_of_two_edits_of_one_state_the_second_is_refused() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    for (expected, revision) in [(None, 1), (Some(1), 2), (Some(2), 3)] {
        let (first, second) = (settings(10), settings(20));
        let (a, b) = tokio::join!(
            svc.save_promo_code("Spring", expected, &first, BY),
            svc.save_promo_code("SPRING", expected, &second, BY)
        );
        let (kept, refused) = match (a.unwrap(), b.unwrap()) {
            (CodeSaved::Saved, other) => (10, other),
            (other, CodeSaved::Saved) => (20, other),
            both => panic!("neither was saved: {both:?}"),
        };
        let want = expected.map_or(CodeSaved::Taken, |at| CodeSaved::Stale(at + 1));
        assert_eq!(refused, want);
        assert_eq!(stored(&pool).await, [("SPRING".to_owned(), kept, revision)]);
    }
    let e = svc
        .save_promo_code("SPRINT", Some(1), &settings(10), BY)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    let off = CodeSettings {
        active: false,
        ..settings(10)
    };
    svc.save_promo_code("SPRING", Some(3), &off, BY).await.unwrap();
    let again = svc.save_promo_code("spring", None, &settings(10), BY).await.unwrap();
    assert_eq!(again, CodeSaved::Taken, "a code that is off is not given out again");
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_setting_outside_its_rule_is_refused_by_the_module() {
    type Change = fn(&mut CodeSettings);
    fn sum(amount: i64, currency: &str) -> Option<SmallestSum> {
        Some(SmallestSum {
            amount,
            currency: currency.into(),
        })
    }
    let cases: [(&str, Change); 14] = [
        ("percent", |c| c.percent = 0),
        ("percent", |c| c.percent = 91),
        ("percent", |c| c.percent = (1 << 32) + 10),
        ("starts_at", |c| c.starts_at = Some("now".into())),
        ("ends_at", |c| c.ends_at = Some("2027-02-30T00:00:00Z".into())),
        ("max_uses", |c| c.max_uses = Some(0)),
        ("max_uses", |c| c.max_uses = Some(MAX_CODE_USES + 1)),
        ("smallest_sum", |c| c.smallest_sum = sum(0, "PLN")),
        ("smallest_sum", |c| c.smallest_sum = sum(MAX_PRICE + 1, "PLN")),
        ("currency", |c| c.smallest_sum = sum(1, "pln")),
        ("currency", |c| c.smallest_sum = sum(1, "")),
        ("products", |c| c.products = Some(Vec::new())),
        ("products", |c| c.products = Some(vec!["chair".into()])),
        ("products", |c| {
            c.products = Some(vec![
                "00000000-0000-4000-8000-000000000000".into();
                MAX_CODE_PRODUCTS + 1
            ])
        }),
    ];
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    for (field, change) in cases {
        let mut c = settings(10);
        change(&mut c);
        assert_eq!(c.problems().into_keys().collect::<Vec<_>>(), [field], "{c:?}");
        let e = svc.save_promo_code("SPRING", None, &c, BY).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{c:?}");
    }
    let e = svc.save_promo_code("no", None, &settings(10), BY).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let window = |from: &str, until: &str| CodeSettings {
        starts_at: Some(from.into()),
        ends_at: Some(until.into()),
        ..settings(10)
    };
    // The same instant in two zones.
    let empty = window("2027-01-01T01:00:00+01:00", "2027-01-01T00:00:00Z");
    let e = svc.save_promo_code("SPRING", None, &empty, BY).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let unknown = CodeSettings {
        products: Some(vec!["00000000-0000-4000-8000-000000000000".into()]),
        ..settings(10)
    };
    let e = svc.save_promo_code("SPRING", None, &unknown, BY).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    assert!(e.msg.contains("00000000-0000-4000-8000-000000000000"), "{}", e.msg);
    assert!(stored(&pool).await.is_empty(), "nothing was written");

    let most = CodeSettings {
        max_uses: Some(MAX_CODE_USES),
        once_per_account: true,
        smallest_sum: sum(MAX_PRICE, "PLN"),
        ..window("2027-01-01T00:00:00Z", "2027-01-01T00:00:00.000001Z")
    };
    let most = CodeSettings { percent: 90, ..most };
    add(&svc, &"Z".repeat(32), &most).await;
    let least = CodeSettings {
        max_uses: Some(1),
        smallest_sum: sum(1, "PLN"),
        ..settings(1)
    };
    add(&svc, "0--0", &least).await;
    assert_eq!(stored(&pool).await.len(), 2, "the table takes what the module takes");
    for (code, bad) in [("0--0", empty), ("0--0", unknown)] {
        let e = svc.save_promo_code(code, Some(1), &bad, BY).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
    assert_eq!(
        stored(&pool).await[0],
        ("0--0".into(), 1, 1),
        "a refused edit changes nothing"
    );
    drop_database(&shared, &database, pool).await;
}

fn variant(external_ref: &str, family: Option<&str>) -> ProductDecl {
    ProductDecl {
        group: family.map(|reference| ProductGroup {
            reference: reference.into(),
            name: "Chairs".into(),
        }),
        axes: family
            .iter()
            .map(|_| storeapi::AxisValue {
                axis: "size".into(),
                axis_label: Default::default(),
                value: external_ref.into(),
                value_label: Default::default(),
            })
            .collect(),
        ..decl(external_ref, 1_000)
    }
}

#[tokio::test]
async fn a_code_covers_the_products_it_names_and_not_their_family() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let feed = |decls| svc.upsert_products("feed".into(), decls);
    feed(vec![
        variant("a", Some("chairs")),
        variant("b", Some("chairs")),
        variant("late", None),
        variant("other", None),
    ])
    .await
    .unwrap();
    let mut ids = Vec::new();
    for r in ["a", "b", "late", "other"] {
        ids.push(id_of(&pool, "feed", r).await);
    }
    let named = |of: &[&String]| CodeSettings {
        products: Some(of.iter().map(|id| (*id).clone()).collect()),
        ..settings(10)
    };
    let covered = || async {
        let code = svc.read_promo_code("CHAIRS", &ids).await.unwrap().unwrap();
        code.covered.map(|mut c| {
            c.sort();
            c
        })
    };
    let sorted = |of: &[&String]| {
        let mut of: Vec<String> = of.iter().map(|id| (*id).clone()).collect();
        of.sort();
        Some(of)
    };
    add(&svc, "CHAIRS", &named(&[&ids[0], &ids[1], &ids[0]])).await;
    assert_eq!(
        covered().await,
        sorted(&[&ids[0], &ids[1]]),
        "a product named twice counts once"
    );

    let family = |product: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT (SELECT f.reference FROM store.family_members m JOIN store.families f ON f.id = m.family_id \
                          WHERE m.product_id = $1)",
            )
            .bind(product)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    feed(vec![variant("late", Some("chairs")), variant("b", Some("stools"))])
        .await
        .unwrap();
    assert_eq!(family(ids[2].clone()).await.as_deref(), Some("chairs"));
    assert_eq!(family(ids[1].clone()).await.as_deref(), Some("stools"));
    assert_eq!(
        covered().await,
        sorted(&[&ids[0], &ids[1]]),
        "one that joined is not covered, one that left stays covered"
    );

    let edit = named(&[&ids[1], &ids[3]]);
    svc.save_promo_code("CHAIRS", Some(1), &edit, BY).await.unwrap();
    assert_eq!(covered().await, sorted(&[&ids[1], &ids[3]]));
    svc.save_promo_code("CHAIRS", Some(2), &settings(10), BY).await.unwrap();
    assert_eq!(covered().await, None, "a code for every product");
    drop_database(&shared, &database, pool).await;
}
