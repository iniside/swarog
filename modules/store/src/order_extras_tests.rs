use opsapi::{Identity, Status};
use storeapi::{
    CartLine, LineExtra, Order, CHECKOUT_KEY_USED, CHECKOUT_SHOWN_TOTAL_MISSING, CHECKOUT_TOTAL_CHANGED,
    EXTRA_NOT_FOR_PRODUCT, EXTRA_NOT_OFFERED, EXTRA_OTHER_CURRENCY, EXTRA_TEXT_MISSING, EXTRA_TEXT_WRONG, EXTRA_TWICE,
};

use crate::checkout_code_tests::{cart, conflict, pid, quote, refused, wait_blocked_by};
use crate::company_approval_purge::purge_user;
use crate::delivery::tests::settings as method_settings;
use crate::extra_offers::tests::put;
use crate::extra_offers::{AppliesTo, ExtraSettings};
use crate::order_tests::{line, user};
use crate::orders::CheckoutRequest;
use crate::product_sets::tests as sets;
use crate::quote::extras_tests::{extra, on, with};
use crate::vat::tests::Kit;

pub(crate) fn no_text(price: i64) -> ExtraSettings {
    ExtraSettings {
        text_max: None,
        no_return: false,
        erp_ref: None,
        vat_rate_bp: 800,
        ..on(price)
    }
}

/// A row as it is stored: index, key, Polish and English name, price, rate, ERP product, right to return, text.
type Row = (
    i32,
    String,
    String,
    String,
    i64,
    i32,
    Option<String>,
    bool,
    Option<String>,
);

impl Kit {
    /// The request with the total its quote shows.
    pub(crate) async fn shown(&self, lines: &[CartLine]) -> CheckoutRequest {
        let method = Some(self.s.courier.as_str());
        let quoted = quote(&self.s, lines, None, method).await.unwrap();
        assert!(quoted.lines.iter().all(|l| l.refused_extras.is_empty()));
        cart(lines, None, method, quoted.total)
    }

    pub(crate) async fn buy(&self, who: &Identity, request: &CheckoutRequest) -> Result<Order, opsapi::Error> {
        self.s.svc().checkout(who.clone(), request.clone()).await
    }

    async fn kept(&self, order: &Order) -> Vec<Row> {
        sqlx::query_as(
            "SELECT idx, extra_key, name_pl, name_en, price, vat_rate_bp, erp_ref, no_return, text \
               FROM store.order_line_extras WHERE order_id = $1 ORDER BY idx, extra_key",
        )
        .bind(&order.id)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn orders(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM store.orders")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

/// The product, pieces, set and texts of each line of the order.
fn parts<'a>(o: &'a Order, rows: &'a [Row]) -> Vec<(&'a str, i64, bool, Vec<&'a str>)> {
    let texts = |idx: u32| {
        rows.iter()
            .filter(move |r| r.0 == idx as i32)
            .filter_map(|r| r.8.as_deref())
    };
    let lines = o.lines.iter();
    lines
        .map(|l| {
            (
                l.product_id.as_str(),
                l.quantity,
                l.set.is_some(),
                texts(l.index).collect(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_part_of_a_line_keeps_the_extras_of_its_own_pieces() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    let knife = k.product("knife", 4_000, None).await;
    let book = k.product("book", 1_000, None).await;
    sets::add(svc, &sets::settings(10, &[&[&knife], &[&book]])).await;
    put(svc, "engraving", None, &on(4_900)).await;
    put(svc, "wrap", None, &no_text(900)).await;
    let engraved = |text| extra("engraving", Some(text));

    // "o" with its accent as a character of its own.
    let extras = [extra("wrap", None), engraved(" Zo\u{301}ł ")];
    let request = k.shown(&[with(&knife, 3, &extras), line(&book, 1)]).await;
    let o = k.buy(&user(), &request).await.unwrap();
    assert_eq!(Some(o.total), request.shown_total);
    let delivery = o.delivery.as_ref().unwrap().price;
    assert_eq!(o.total, o.lines_total.unwrap() + 3 * (4_900 + 900) + delivery);
    let rows = k.kept(&o).await;
    let mut knives = parts(&o, &rows);
    knives.retain(|part| part.0 == knife);
    knives.sort_unstable();
    let text = vec!["Zół"];
    assert_eq!(
        knives,
        [(knife.as_str(), 1, true, text.clone()), (&knife, 2, false, text)]
    );
    assert_eq!(rows.len(), 4, "two extras on each part and none on the book");
    let first = rows[0].0;
    let (pl, en) = ("Grawer".to_owned(), "Engraving".to_owned());
    let wants = [
        (
            first,
            "engraving".to_owned(),
            pl.clone(),
            en.clone(),
            4_900,
            2_300,
            Some("ENGRAVING".to_owned()),
            true,
            Some("Zół".to_owned()),
        ),
        (first, "wrap".to_owned(), pl, en, 900, 800, None, false, None),
    ];
    assert_eq!(rows[..2], wants);

    let two = [
        with(&knife, 1, &[engraved("Ala")]),
        with(&knife, 1, &[engraved("Ola")]),
        line(&book, 1),
    ];
    let o = k.buy(&user(), &k.shown(&two).await).await.unwrap();
    let rows = k.kept(&o).await;
    let of_knives: Vec<_> = parts(&o, &rows).into_iter().filter(|part| part.0 == knife).collect();
    assert_eq!(of_knives.iter().filter(|part| part.2).count(), 1, "the set takes one");
    let texts: Vec<_> = of_knives.into_iter().map(|part| (part.1, part.3)).collect();
    assert_eq!(texts, [(1, vec!["Ala"]), (1, vec!["Ola"])]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_smallest_payable_amount_of_an_order_counts_its_extras() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    k.s.save(&k.s.courier, Some(1), &method_settings(0)).await;
    let (pin, clip) = (k.product("pin", 100, None).await, k.product("clip", 100, None).await);
    sets::add(svc, &sets::settings(10, &[&[&pin], &[&clip]])).await;
    put(svc, "wrap", None, &no_text(100)).await;
    let request = k.shown(&[with(&pin, 1, &[extra("wrap", None)]), line(&clip, 1)]).await;
    let o = k.buy(&user(), &request).await.unwrap();
    assert_eq!((o.sets.len(), o.total), (1, 280), "180 alone is below 200");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeat_is_the_same_only_with_the_same_extras_and_texts() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    let knife = k.product("knife", 4_000, None).await;
    put(svc, "engraving", None, &on(4_900)).await;
    put(svc, "wrap", None, &no_text(900)).await;
    let who = user();
    let (wrap, ala) = (extra("wrap", None), extra("engraving", Some("Ala")));
    let lines = [
        with(&knife, 2, &[wrap.clone(), ala.clone()]),
        with(&knife, 1, &[extra("engraving", Some("Ola"))]),
    ];
    let request = k.shown(&lines).await;
    let o = k.buy(&who, &request).await.unwrap();
    let plain = k.shown(&[line(&knife, 3)]).await;
    let bare = k.buy(&who, &plain).await.unwrap();

    // Nothing of what changed since is looked at.
    let off = |settings| ExtraSettings {
        active: false,
        ..settings
    };
    put(svc, "engraving", Some(1), &off(on(1))).await;
    put(svc, "wrap", Some(1), &off(no_text(1))).await;
    let again = |lines: &[CartLine]| CheckoutRequest {
        lines: lines.to_vec(),
        ..request.clone()
    };
    let ola = &lines[1];
    let same = [
        lines.to_vec(),
        vec![
            with(&knife, 1, &[ala.clone(), wrap.clone()]),
            with(&knife, 1, &[wrap.clone(), extra("engraving", Some(" Ala "))]),
            ola.clone(),
        ],
    ];
    for lines in &same {
        assert_eq!(k.buy(&who, &again(lines)).await.unwrap(), o);
    }
    let other = |extras: &[LineExtra]| vec![with(&knife, 2, extras), ola.clone()];
    let others = [
        other(&[wrap.clone(), extra("engraving", Some("ala"))]),
        other(&[wrap.clone(), extra("engraving", None)]),
        other(std::slice::from_ref(&ala)),
        other(&[wrap.clone(), wrap.clone(), ala.clone()]),
        vec![ola.clone(), lines[0].clone()],
        vec![line(&knife, 3)],
    ];
    for lines in &others {
        let answer = refused(k.buy(&who, &again(lines)).await);
        assert_eq!(answer, conflict(CHECKOUT_KEY_USED), "{lines:?}");
    }
    let dressed = CheckoutRequest {
        lines: vec![with(&knife, 3, &[wrap])],
        ..plain.clone()
    };
    assert_eq!(refused(k.buy(&who, &dressed).await), conflict(CHECKOUT_KEY_USED));
    assert_eq!(k.buy(&who, &plain).await.unwrap(), bare);
    assert_eq!(k.orders().await, 2);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_says_why_an_extra_cannot_be_had_and_makes_no_order() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    let knife = k.product("knife", 4_000, None).await;
    let pan = k.product("pan", 1_000, None).await;
    let for_pans = ExtraSettings {
        applies_to: AppliesTo::Products(vec![pan.clone()]),
        ..no_text(10)
    };
    let abroad = ExtraSettings {
        currency: "EUR".into(),
        ..no_text(10)
    };
    let off = ExtraSettings {
        active: false,
        ..no_text(10)
    };
    for (key, offer) in [
        ("engraving", &on(4_900)),
        ("wrap", &no_text(900)),
        ("pans", &for_pans),
        ("abroad", &abroad),
        ("off", &off),
    ] {
        put(svc, key, None, offer).await;
    }
    let method = Some(k.s.courier.as_str());
    let long = "x".repeat(41);
    let wrap = extra("wrap", None);
    let cases = [
        (vec![extra("nobody", None)], EXTRA_NOT_OFFERED),
        (vec![extra("no\0key", None)], EXTRA_NOT_OFFERED),
        (vec![extra("off", None)], EXTRA_NOT_OFFERED),
        (vec![extra("pans", None)], EXTRA_NOT_FOR_PRODUCT),
        (vec![extra("abroad", None)], EXTRA_OTHER_CURRENCY),
        (vec![wrap.clone(), wrap.clone()], EXTRA_TWICE),
        (vec![extra("wrap", Some("Ala"))], EXTRA_TEXT_WRONG),
        (vec![extra("engraving", Some(&long))], EXTRA_TEXT_WRONG),
        (vec![extra("engraving", Some("a\0b"))], EXTRA_TEXT_WRONG),
        (vec![wrap.clone(), extra("engraving", None)], EXTRA_TEXT_MISSING),
        (vec![extra("engraving", Some("  "))], EXTRA_TEXT_MISSING),
    ];
    for (extras, word) in cases {
        let lines = [with(&pan, 1, &[extra("pans", None)]), with(&knife, 1, &extras)];
        let answer = refused(k.buy(&user(), &cart(&lines, None, method, 1)).await);
        assert_eq!(answer, conflict(word), "{extras:?}");
    }

    let request = k.shown(&[with(&knife, 1, &[wrap])]).await;
    let hidden = CheckoutRequest {
        shown_total: None,
        ..request.clone()
    };
    let missing = (Status::Invalid, CHECKOUT_SHOWN_TOTAL_MISSING.to_owned());
    assert_eq!(refused(k.buy(&user(), &hidden).await), missing);
    put(svc, "wrap", Some(1), &no_text(901)).await;
    assert_eq!(
        refused(k.buy(&user(), &request).await),
        conflict(CHECKOUT_TOTAL_CHANGED)
    );
    let held: i64 = sqlx::query_scalar("SELECT count(*) FROM store.reservations")
        .fetch_one(&k.pool)
        .await
        .unwrap();
    assert_eq!((k.orders().await, held), (0, 0));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_text_is_written_after_the_deletion_of_its_account() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    let knife = k.product("knife", 4_000, None).await;
    put(svc, "engraving", None, &on(4_900)).await;
    let who = user();
    let engraved = [with(&knife, 1, &[extra("engraving", Some("Ala"))])];
    let before = k.shown(&engraved).await;
    let o = k.buy(&who, &before).await.unwrap();

    let mut tx = k.pool.begin().await.unwrap();
    let holder = pid(&mut tx).await;
    purge_user(&mut tx, who.user_id().unwrap()).await.unwrap();
    let late = tokio::spawn({
        let (svc, who, request) = (svc.clone(), who.clone(), k.shown(&engraved).await);
        async move { svc.checkout(who, request).await }
    });
    wait_blocked_by(&k.pool, holder).await;
    tx.commit().await.unwrap();
    assert_eq!(late.await.unwrap().unwrap_err().status, Status::Forbidden);
    assert_eq!(k.orders().await, 1);
    assert_eq!(k.buy(&who, &before).await.unwrap().id, o.id);
    k.close().await;
}
