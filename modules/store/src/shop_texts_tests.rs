use opsapi::Status;
use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use crate::families_tests::{both, family_id, in_group};
use crate::shop_texts::*;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::Service;

const BY: &str = "tester";

fn words(name: &str) -> ShopTexts {
    ShopTexts {
        names: both(name),
        tagline: both("Tagline"),
        ..ShopTexts::default()
    }
}

async fn card(svc: &Service, id: &str) -> FamilyCard {
    let mut cursor = String::new();
    loop {
        let page = svc.list_families(cursor, 100, None, None, None, None).await.unwrap();
        if let Some(card) = page.items.into_iter().find(|c| c.id == id) {
            return card;
        }
        assert!(!page.next_cursor.is_empty(), "{id} is not listed");
        cursor = page.next_cursor;
    }
}

/// The names the family of `id` shows, the same on its card and on its page.
async fn names(svc: &Service, id: &str) -> LocalText {
    let view = svc.get_family(id.into()).await.unwrap();
    let card = card(svc, &view.id).await;
    assert_eq!(
        (&card.names, &card.tagline, &card.badge, &card.tags),
        (&view.names, &view.tagline, &view.badge, &view.tags)
    );
    view.names
}

async fn save(svc: &Service, id: &str, expected: u64, texts: &ShopTexts) {
    let saved = svc.save_shop_texts(id, expected, texts, BY).await.unwrap();
    assert_eq!(saved, Saved::Saved);
}

/// Two products of a new source, `low` the one with the lower id.
async fn two_products(svc: &Service, pool: &PgPool) -> (String, [(&'static str, String); 2]) {
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("a", 1), decl("b", 1)])
        .await
        .unwrap();
    let mut ids = [
        ("a", id_of(pool, &source, "a").await),
        ("b", id_of(pool, &source, "b").await),
    ];
    ids.sort_by(|x, y| x.1.cmp(&y.1));
    (source, ids)
}

#[tokio::test]
async fn every_text_wins_over_the_feed_field_by_field_and_a_sync_leaves_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let fed = |title: &str| {
        let mut d = decl("a", 1);
        d.texts.title = both(title);
        d.texts.description = both(title);
        d
    };
    svc.upsert_products(source.clone(), vec![fed("Feed")]).await.unwrap();
    let id = id_of(&pool, &source, "a").await;
    let pl = |t: &str| LocalText {
        pl: Some(t.into()),
        en: None,
    };
    let texts = ShopTexts {
        names: pl("Nóż"),
        tagline: both("Tagline"),
        description: pl("Opis\n\tdalej"),
        care: both("Care"),
        badge: pl("Nowość"),
        tags: vec![both("Tag"), pl("Kuchnia")],
        specs: vec![Spec {
            label: both("Hardness"),
            value: both("60 HRC"),
        }],
    };
    save(&svc, &id, 0, &texts).await;

    for title in ["Feed", "Feed 2"] {
        svc.upsert_products(source.clone(), vec![fed(title)]).await.unwrap();
        let mixed = |shop: &str| LocalText {
            pl: Some(shop.into()),
            en: Some(title.into()),
        };
        let view = svc.get_family(id.clone()).await.unwrap();
        assert_eq!(
            (&view.names, &view.description),
            (&mixed("Nóż"), &mixed("Opis\n\tdalej"))
        );
        assert_eq!(
            (&view.tagline, &view.care, &view.badge),
            (&both("Tagline"), &both("Care"), &pl("Nowość"))
        );
        assert_eq!((&view.tags, &view.specs), (&texts.tags, &texts.specs));
        assert_eq!(
            view.variants[0].texts.title,
            both(title),
            "a variant keeps the feed's words"
        );
        assert_eq!(names(&svc, &id).await, mixed("Nóż"));
    }

    save(
        &svc,
        &id,
        1,
        &ShopTexts {
            names: LocalText::default(),
            ..texts.clone()
        },
    )
    .await;
    assert_eq!(
        names(&svc, &id).await,
        both("Feed 2"),
        "an emptied name shows the feed's"
    );
    save(&svc, &id, 2, &ShopTexts::default()).await;
    let view = svc.get_family(id).await.unwrap();
    assert_eq!(view.description, both("Feed 2"));
    assert!(view.tagline.is_empty() && view.care.is_empty() && view.badge.is_empty());
    assert!(view.tags.is_empty() && view.specs.is_empty());
}

#[tokio::test]
async fn a_product_brings_its_texts_into_a_family_and_takes_them_out_again() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (source, [(low_ref, low), (high_ref, high)]) = two_products(&svc, &pool).await;
    save(&svc, &high, 0, &words("High")).await;

    let joined = || vec![in_group(low_ref, "g", "s"), in_group(high_ref, "g", "m")];
    svc.upsert_products(source.clone(), joined()).await.unwrap();
    let family = family_id(&pool, &source, "g").await;
    assert_eq!(names(&svc, &family).await, both("High"), "the only member with texts");

    svc.upsert_products(source.clone(), vec![decl(low_ref, 1)])
        .await
        .unwrap();
    assert!(names(&svc, &low).await.is_empty());
    save(&svc, &low, 0, &words("Low")).await;
    svc.upsert_products(source.clone(), joined()).await.unwrap();
    assert_eq!(names(&svc, &family).await, both("Low"), "the lowest id of two");

    svc.retire(source.clone(), low_ref.into()).await.unwrap();
    assert_eq!(
        names(&svc, &family).await,
        both("Low"),
        "retiring a member changes no words"
    );
    svc.upsert_products(source.clone(), joined()).await.unwrap();

    save(&svc, &family, 0, &words("Family")).await;
    assert_eq!(names(&svc, &low).await, both("Family"), "the family's own win");
    svc.upsert_products(source.clone(), joined()).await.unwrap();
    assert_eq!(names(&svc, &high).await, both("Family"));

    svc.upsert_products(source.clone(), vec![decl(low_ref, 1), decl(high_ref, 1)])
        .await
        .unwrap();
    assert_eq!(names(&svc, &low).await, both("Low"));
    assert_eq!(names(&svc, &high).await, both("High"));
    svc.upsert_products(source, joined()).await.unwrap();
    assert_eq!(
        names(&svc, &family).await,
        both("Family"),
        "the emptied group kept its own"
    );
}

#[tokio::test]
async fn emptied_family_texts_do_not_give_way_to_the_members_ones() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (source, [(low_ref, low), (high_ref, high)]) = two_products(&svc, &pool).await;
    save(&svc, &low, 0, &words("Low")).await;
    save(&svc, &high, 0, &words("High")).await;
    svc.upsert_products(source.clone(), vec![in_group(low_ref, "g", "s")])
        .await
        .unwrap();
    let family = family_id(&pool, &source, "g").await;
    assert_eq!(names(&svc, &family).await, both("Low"));

    save(&svc, &family, 0, &ShopTexts::default()).await;
    assert!(
        names(&svc, &family).await.is_empty(),
        "what the operator emptied stays gone"
    );

    svc.upsert_products(source.clone(), vec![in_group(high_ref, "g", "m")])
        .await
        .unwrap();
    assert_eq!(
        names(&svc, &family).await,
        both("High"),
        "a later member still brings its own"
    );

    svc.upsert_products(source.clone(), vec![decl(low_ref, 1)])
        .await
        .unwrap();
    assert_eq!(names(&svc, &low).await, both("Low"), "and the first one kept its texts");
    save(&svc, &low, 1, &words("Low again")).await;
    svc.upsert_products(source, vec![in_group(low_ref, "g", "s")])
        .await
        .unwrap();
    assert_eq!(
        names(&svc, &family).await,
        both("Low again"),
        "texts written since then count"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_edits_of_one_state_the_second_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (source, [(low_ref, low), _]) = two_products(&svc, &pool).await;
    for expected in [0, 1] {
        let (first, second) = (words("First"), words("Second"));
        let (a, b) = tokio::join!(
            svc.save_shop_texts(&low, expected, &first, BY),
            svc.save_shop_texts(&low, expected, &second, BY)
        );
        let (kept, refused) = match (a.unwrap(), b.unwrap()) {
            (Saved::Saved, other) => ("First", other),
            (other, Saved::Saved) => ("Second", other),
            both => panic!("neither was saved: {both:?}"),
        };
        assert_eq!(refused, Saved::Stale(expected + 1));
        assert_eq!(names(&svc, &low).await, both(kept));
    }
    assert_eq!(
        svc.save_shop_texts(&low, 0, &words("Old"), BY).await.unwrap(),
        Saved::Stale(2)
    );

    svc.upsert_products(source, vec![in_group(low_ref, "g", "s")])
        .await
        .unwrap();
    let e = svc.save_shop_texts(&low, 2, &words("Late"), BY).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict, "a member's texts are not edited");
    let nobody = "00000000-0000-4000-8000-000000000000";
    let e = svc.save_shop_texts(nobody, 0, &words("X"), BY).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
}

#[test]
fn each_text_is_refused_over_its_cap_or_with_a_control_character() {
    let pl = |t: String| LocalText { pl: Some(t), en: None };
    let en = |t: String| LocalText { pl: None, en: Some(t) };
    type Put = fn(&mut ShopTexts, LocalText);
    let fields: [(&str, usize, bool, Put); 7] = [
        ("name", MAX_LOCAL_TITLE_BYTES, false, |t, v| t.names = v),
        ("tagline", MAX_TAGLINE_BYTES, false, |t, v| t.tagline = v),
        ("badge", MAX_BADGE_BYTES, false, |t, v| t.badge = v),
        ("description", MAX_LONG_TEXT_BYTES, true, |t, v| t.description = v),
        ("care", MAX_LONG_TEXT_BYTES, true, |t, v| t.care = v),
        ("tags", MAX_TAG_BYTES, false, |t, v| t.tags = vec![v]),
        ("specs", MAX_SPEC_LABEL_BYTES, false, |t, v| {
            t.specs = vec![Spec {
                label: v.clone(),
                value: v,
            }]
        }),
    ];
    for (key, cap, long, put) in fields {
        for (lang, side) in [("pl", &pl as &dyn Fn(String) -> LocalText), ("en", &en)] {
            let column = if key == "tags" || key == "specs" {
                key.to_string()
            } else {
                format!("{key}_{lang}")
            };
            let refused = |value: String| {
                let mut texts = ShopTexts::default();
                put(&mut texts, side(value));
                let found = texts.problems();
                assert!(found.keys().all(|k| *k == column), "{column}: {found:?}");
                !found.is_empty()
            };
            assert!(!refused("x".repeat(cap)), "{column} at its cap");
            assert!(refused("x".repeat(cap + 1)), "{column} over its cap");
            assert!(refused(String::new()), "{column} empty");
            for c in ['\0', '\u{1}', '\r', '\u{7f}', '\u{85}'] {
                assert!(refused(format!("a{c}b")), "{column} with {c:?}");
            }
            for c in ['\n', '\t'] {
                assert_eq!(refused(format!("a{c}b")), !long, "{column} with {c:?}");
            }
        }
    }
    let spec = |label: LocalText, value: LocalText| ShopTexts {
        specs: vec![Spec { label, value }],
        ..ShopTexts::default()
    };
    let long = "x".repeat(MAX_SPEC_VALUE_BYTES);
    assert!(spec(pl("a".into()), pl(long.clone())).problems().is_empty());
    assert!(!spec(pl("a".into()), pl(long + "x")).problems().is_empty());
    assert!(!spec(pl("a".into()), en("b".into())).problems().is_empty());
    let many = |tags: usize, specs: usize| ShopTexts {
        tags: vec![both("t"); tags],
        specs: vec![
            Spec {
                label: both("l"),
                value: both("v")
            };
            specs
        ],
        ..ShopTexts::default()
    };
    assert!(many(MAX_TAGS, MAX_SPECS).problems().is_empty());
    assert_eq!(many(MAX_TAGS + 1, MAX_SPECS + 1).problems().len(), 2);
}

/// The other half of the frame is the feed's: `the_largest_page_of_feed_values_fits_the_edge_frame`.
#[test]
fn the_largest_shop_texts_of_a_page_fit_the_edge_frame() {
    let two = |n: usize| both(&"\"".repeat(n));
    let card = (
        two(MAX_LOCAL_TITLE_BYTES),
        two(MAX_TAGLINE_BYTES),
        two(MAX_BADGE_BYTES),
        vec![two(MAX_TAG_BYTES); MAX_TAGS],
    );
    let bytes = serde_json::to_vec(&vec![card; MAX_PAGE_LIMIT as usize]).unwrap().len();
    assert!(bytes < edge::MAX_FRAME / 4, "{bytes} bytes");
}

/// `product` in the group "g", with what `change` does to its offer.
fn offered(external_ref: &str, change: impl Fn(&mut Offer)) -> ProductDecl {
    let mut d = in_group(external_ref, "g", external_ref);
    change(&mut d.offer);
    d
}

const FUTURE: &str = "2099-01-01T00:00:00Z";
const PAST: &str = "2020-01-01T00:00:00Z";

#[tokio::test]
async fn a_member_lends_its_texts_only_once_it_is_released() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (source, [(low_ref, low), (high_ref, high)]) = two_products(&svc, &pool).await;
    save(&svc, &low, 0, &words("Low")).await;
    save(&svc, &high, 0, &words("High")).await;

    let set = |change: fn(&mut Offer), retired: bool| {
        let (svc, source) = (&svc, source.clone());
        async move {
            let decls = vec![offered(low_ref, change), offered(high_ref, |_| {})];
            svc.upsert_products(source.clone(), decls).await.unwrap();
            if retired {
                svc.retire(source, low_ref.into()).await.unwrap();
            }
        }
    };
    let future: fn(&mut Offer) = |o| o.available_from = Some(FUTURE.into());
    let off: fn(&mut Offer) = |o| o.active = false;
    let ended: fn(&mut Offer) = |o| o.available_until = Some(PAST.into());
    let cases = [
        ("on sale and sold out", (|_| {}) as fn(&mut Offer), false, "Low"),
        ("its sale starts in the future", future, false, "High"),
        ("retired before its sale starts", future, true, "High"),
        ("switched off", off, false, "High"),
        ("retired while switched off", off, true, "High"),
        ("switched back on", |_| {}, false, "Low"),
        ("retired", |_| {}, true, "Low"),
        ("its sale has ended", ended, false, "Low"),
    ];
    for (state, change, retired, shown) in cases {
        set(change, retired).await;
        let family = family_id(&pool, &source, "g").await;
        assert_eq!(names(&svc, &family).await, both(shown), "{state}");
    }

    set(future, false).await;
    let family = family_id(&pool, &source, "g").await;
    assert_eq!(names(&svc, &family).await, both("High"));
    sqlx::query("UPDATE store.offers SET available_from = now() - interval '1 second' WHERE product_id = $1")
        .bind(&low)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(names(&svc, &family).await, both("Low"), "the start date passed");
}

#[tokio::test]
async fn emptying_a_family_turns_down_only_what_its_members_lent() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (source, [(low_ref, low), (high_ref, high)]) = two_products(&svc, &pool).await;
    save(&svc, &low, 0, &words("Low")).await;
    save(&svc, &high, 0, &words("High")).await;
    let set = |low_active: bool| {
        let decls = vec![offered(low_ref, |o| o.active = low_active), offered(high_ref, |_| {})];
        let (svc, source) = (&svc, source.clone());
        async move { svc.upsert_products(source, decls).await.unwrap() }
    };

    set(false).await;
    let family = family_id(&pool, &source, "g").await;
    save(&svc, &family, 0, &ShopTexts::default()).await;
    assert!(names(&svc, &family).await.is_empty(), "nor does the held one show");
    set(true).await;
    assert_eq!(names(&svc, &family).await, both("Low"), "released after the save");

    save(&svc, &family, 1, &ShopTexts::default()).await;
    set(false).await;
    save(&svc, &family, 2, &ShopTexts::default()).await;
    set(true).await;
    assert!(
        names(&svc, &family).await.is_empty(),
        "turned down once, it stays so through a save while it was off"
    );
}
