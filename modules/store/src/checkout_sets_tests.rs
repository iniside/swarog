//! A checkout of a cart with product sets: that it takes what the quote showed, how its order is split and
//! repeated, and what its payment and refunds come to.

use std::sync::Arc;

use controlplane::{Primitive, Provider};
use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::{
    CartLine, CartQuote, Order, OrderLine, CHECKOUT_KEY_USED, CHECKOUT_TOTAL_CHANGED, CODE_ALREADY_USED,
    CODE_SETS_CHEAPER,
};
use testdb::test_pool;

use crate::admin::tests::{admin, query};
use crate::checkout_code_tests::{
    cart, conflict, new_code, over_edge, pid, products, quote, refused, wait_blocked_by, while_open,
};
use crate::code_with_sets::tests::WORDS;
use crate::order_delivery::tests::{paid_event, shop, Shop, PRICE};
use crate::order_tests::{available, line, order, payment, user};
use crate::orders::CheckoutRequest;
use crate::partial_refund_tests::{ask, asked, status};
use crate::payment_tests::fake;
use crate::product_sets::tests as sets;
use crate::product_sets::SetSettings;
use crate::promo_codes::tests::settings;
use crate::promo_codes::CodeSettings;
use crate::tests::{drop_database, own_database, unique};
use crate::{PaidOutcome, Service};

const BY: &str = "tester";

/// A shop in a database of its own, since the setting of a code with sets is one for the whole shop.
struct Kit {
    shared: PgPool,
    database: String,
    pool: PgPool,
    s: Shop,
}

impl Kit {
    async fn new() -> Option<Kit> {
        let shared = test_pool().await?;
        let (database, pool) = own_database(&shared).await;
        // Only `migrate` runs, so the address the plane would listen at is never used.
        let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn().to_string()).unwrap();
        plane.migrate().await.unwrap();
        let s = shop(&pool).await;
        Some(Kit {
            shared,
            database,
            pool,
            s,
        })
    }

    fn svc(&self) -> &Arc<Service> {
        self.s.svc()
    }

    async fn close(self) {
        drop(self.s);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    /// Products at these prices and a set of the first two.
    async fn with_set(&self, percent: i64, prices: &[i64]) -> (Vec<String>, String, SetSettings) {
        let ids = products(&self.s, &self.pool, prices).await;
        let settings = sets::settings(percent, &[&[&ids[0]], &[&ids[1]]]);
        let id = sets::add(self.svc(), &settings).await;
        (ids, id, settings)
    }

    async fn set_word(&self, word: &str) {
        let revision: Option<i64> = sqlx::query_scalar("SELECT revision FROM store.code_with_sets")
            .fetch_optional(&self.pool)
            .await
            .unwrap();
        let revision = revision.unwrap_or(0) as u64;
        self.svc().save_code_with_sets(revision, word, BY).await.unwrap();
    }

    async fn quote(&self, lines: &[CartLine], code: Option<&str>) -> CartQuote {
        quote(&self.s, lines, code, Some(&self.s.courier)).await.unwrap()
    }

    fn request(&self, lines: &[CartLine], code: Option<&str>, shown_total: i64) -> CheckoutRequest {
        cart(lines, code, Some(&self.s.courier), shown_total)
    }

    /// Checks the cart out for the total it is quoted, and not for one beside it.
    async fn bought(&self, who: &Identity, lines: &[CartLine], code: Option<&str>) -> (CartQuote, Order) {
        let quoted = self.quote(lines, code).await;
        for beside in [quoted.total - 1, quoted.total + 1] {
            let answer = self
                .svc()
                .checkout(who.clone(), self.request(lines, code, beside))
                .await;
            assert_eq!(refused(answer), conflict(CHECKOUT_TOTAL_CHANGED));
        }
        let r = self.request(lines, code, quoted.total);
        let o = self.svc().checkout(who.clone(), r).await.unwrap();
        self.as_quoted(&o, &quoted, lines).await;
        (quoted, o)
    }

    /// The order is what was quoted and its amounts add up.
    async fn as_quoted(&self, o: &Order, quoted: &CartQuote, lines: &[CartLine]) {
        assert_eq!(o.total, quoted.total);
        let told: Vec<_> = o
            .sets
            .iter()
            .map(|s| (&s.id, &s.name, s.percent, s.times, s.taken_off))
            .collect();
        let want: Vec<_> = quoted
            .sets
            .iter()
            .map(|s| (&s.id, &s.name, s.percent, s.times, s.taken_off))
            .collect();
        assert_eq!(told, want);
        let made: Vec<_> = o.lines.iter().map(kept).collect();
        let mut want = Vec::new();
        for l in &quoted.lines {
            if quoted.sets.is_empty() {
                let before = quoted.code.as_ref().map(|_| l.list_price);
                want.push((l.product_id.clone(), l.quantity, l.unit_price, before, None));
            }
            for p in &l.pieces {
                let before = quoted.code.as_ref().map(|_| p.set_price);
                let set = p.set.clone().map(|set| (set, p.list_price));
                want.push((l.product_id.clone(), p.quantity, p.unit_price, before, set));
            }
        }
        assert_eq!(made, want);
        assert!(o.lines.iter().map(|l| l.index).eq(0..o.lines.len() as u32));

        let paid: i64 = o.lines.iter().map(|l| l.unit_price * l.quantity).sum();
        assert_eq!(o.lines_total, Some(paid));
        assert_eq!(o.total, paid + o.delivery.as_ref().map_or(0, |d| d.price));
        let before_code = |l: &OrderLine| l.list_price.unwrap_or(l.unit_price);
        let by_code: i64 = o
            .lines
            .iter()
            .map(|l| (before_code(l) - l.unit_price) * l.quantity)
            .sum();
        assert_eq!(by_code, o.code.as_ref().map_or(0, |c| c.taken_off));
        for set in &o.sets {
            let of_set = o.lines.iter().filter(|l| l.set.as_ref() == Some(&set.id));
            let off = of_set.map(|l| (l.price_before_set.unwrap() - before_code(l)) * l.quantity);
            assert_eq!(off.sum::<i64>(), set.taken_off);
        }
        let by_sets: i64 = o.sets.iter().map(|s| s.taken_off).sum();
        assert_eq!(quoted.list_total - by_sets - by_code, paid);

        let held: Vec<(String, i64)> = sqlx::query_as(
            "SELECT product_id, quantity FROM store.reservations WHERE hold_id = $1 ORDER BY product_id",
        )
        .bind(&o.id)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        for (product_id, quantity) in &held {
            let asked = lines.iter().filter(|l| l.product_id == *product_id);
            assert_eq!(asked.map(|l| l.quantity).sum::<i64>(), *quantity);
            let made = o.lines.iter().filter(|l| l.product_id == *product_id);
            assert_eq!(made.map(|l| l.quantity).sum::<i64>(), *quantity);
        }
        assert!(lines.iter().all(|l| held.iter().any(|(id, _)| *id == l.product_id)));
    }

    async fn cancel(&self, who: &Identity, o: Order) {
        self.svc().cancel_order(who.clone(), o.id).await.unwrap();
    }
}

type Kept = (String, i64, i64, Option<i64>, Option<(String, i64)>);

fn kept(l: &OrderLine) -> Kept {
    assert_eq!(l.set.is_some(), l.price_before_set.is_some());
    let set = l.set.clone().zip(l.price_before_set);
    (l.product_id.clone(), l.quantity, l.unit_price, l.list_price, set)
}

fn units(o: &Order) -> Vec<(i64, i64)> {
    o.lines.iter().map(|l| (l.quantity, l.unit_price)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_setting_is_checked_out_for_the_total_it_was_quoted() {
    let Some(k) = Kit::new().await else { return };
    let (ids, _, _) = k.with_set(10, &[40_000, 10_000, 333]).await;
    let (knife, sharpener, board) = (&ids[0], &ids[1], &ids[2]);
    let twenty = new_code(&k.s, &settings(20)).await;
    let boards = CodeSettings {
        products: Some(vec![board.clone()]),
        ..settings(15)
    };
    let boards = new_code(&k.s, &boards).await;
    let who = user();
    let one = [line(knife, 1), line(sharpener, 1)];
    let carts = [
        vec![line(knife, 3), line(sharpener, 1), line(board, 2)],
        vec![line(sharpener, 2), line(knife, 1), line(board, 1), line(knife, 2)],
        vec![line(board, 3)],
        vec![line(board, 1), line(knife, 1)],
    ];
    for (_, word) in WORDS {
        k.set_word(word).await;
        let (_, o) = k.bought(&who, &one, None).await;
        assert_eq!((o.total, o.sets.len()), (45_000, 1), "{word}");
        k.cancel(&who, o).await;

        let (_, o) = k.bought(&who, &one, Some(&twenty)).await;
        let (total, sets) = match word {
            "both" => (36_000, 1),
            "one_of_them" => (40_000, 0),
            "dearest_piece" => (41_000, 1),
            _ => (44_000, 1),
        };
        assert_eq!((o.total, o.sets.len()), (total, sets), "{word}");
        k.cancel(&who, o).await;

        for lines in &carts {
            let (_, o) = k.bought(&who, lines, None).await;
            k.cancel(&who, o).await;
            for code in [&twenty, &boards] {
                let quoted = k.quote(lines, Some(code)).await;
                if let Some(refusal) = quoted.refusal {
                    let r = k.request(lines, Some(code), quoted.total);
                    let answer = k.svc().checkout(who.clone(), r).await;
                    assert_eq!(refused(answer), conflict(&refusal.reason), "{word}");
                    continue;
                }
                let (_, o) = k.bought(&who, lines, Some(code)).await;
                k.cancel(&who, o).await;
            }
        }
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_the_sets_beat_refuses_the_checkout_and_keeps_its_use() {
    let Some(k) = Kit::new().await else { return };
    let (ids, ..) = k.with_set(10, &[40_000, 10_000, 60_000]).await;
    k.set_word("one_of_them").await;
    let once = CodeSettings {
        once_per_account: true,
        max_uses: Some(1),
        ..settings(5)
    };
    let code = new_code(&k.s, &once).await;
    let who = user();
    let lines = [line(&ids[0], 1), line(&ids[1], 1)];
    let press = |lines: &[CartLine], total| k.svc().checkout(who.clone(), k.request(lines, Some(&code), total));
    assert_eq!(refused(press(&lines, 45_000).await), conflict(CODE_SETS_CHEAPER));
    let o = press(&lines[..1], 38_000).await.unwrap();
    assert_eq!(k.svc().mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
    let used = refused(press(&lines, 45_000).await);
    assert_eq!(used, conflict(CODE_ALREADY_USED), "the code's own reason comes first");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_savings_add_up_where_pieces_of_a_line_end_at_one_price() {
    let Some(k) = Kit::new().await else { return };
    let (ids, set, _) = k.with_set(20, &[30_000, 10_000]).await;
    let code = new_code(&k.s, &settings(20)).await;
    let who = user();
    k.set_word("dearest_piece").await;
    let (_, o) = k.bought(&who, &[line(&ids[0], 2), line(&ids[1], 1)], Some(&code)).await;
    let made: Vec<Kept> = o.lines.iter().map(kept).collect();
    let in_set = |id: &String, unit, list| (id.clone(), 1, unit, Some(unit), Some((set.clone(), list)));
    assert_eq!(
        made,
        [
            in_set(&ids[0], 24_000, 30_000),
            (ids[0].clone(), 1, 24_000, Some(30_000), None),
            in_set(&ids[1], 8_000, 10_000),
        ]
    );
    let taken_off = (o.sets[0].taken_off, o.code.as_ref().unwrap().taken_off);
    assert_eq!(taken_off, (8_000, 6_000));
    k.cancel(&who, o).await;

    // The code takes the one piece the set makes cheaper, and the set stays on the order.
    let (ids, set, _) = k.with_set(10, &[30_000, 1]).await;
    let (_, o) = k.bought(&who, &[line(&ids[0], 1), line(&ids[1], 1)], Some(&code)).await;
    assert_eq!((o.sets[0].times, o.sets[0].taken_off), (1, 0));
    let made: Vec<Kept> = o.lines.iter().map(kept).collect();
    assert_eq!(
        made,
        [
            (ids[0].clone(), 1, 24_000, Some(30_000), None),
            (ids[1].clone(), 1, 1, Some(1), Some((set, 1))),
        ]
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_split_order_answers_its_own_request_and_no_other() {
    let Some(k) = Kit::new().await else { return };
    let (ids, set, saved) = k.with_set(10, &[30_000, 10_000]).await;
    let (knife, sharpener) = (&ids[0], &ids[1]);
    let who = user();
    let lines = [line(knife, 3), line(sharpener, 1)];
    let total = 96_000;
    let r = k.request(&lines, None, total);
    let press = |lines: &[CartLine]| {
        let r = CheckoutRequest {
            lines: lines.to_vec(),
            ..r.clone()
        };
        k.svc().checkout(who.clone(), r)
    };
    let o = press(&lines).await.unwrap();
    assert_eq!(units(&o), [(1, 27_000), (2, 30_000), (1, 9_000)]);
    assert_eq!(press(&lines).await.unwrap(), o);
    let parted = [line(knife, 1), line(knife, 2), line(sharpener, 1)];
    assert_eq!(
        press(&parted).await.unwrap(),
        o,
        "the same pieces in neighbouring lines"
    );
    for other in [
        &[line(knife, 2), line(sharpener, 1)][..],
        &[line(knife, 3)],
        &[line(sharpener, 1), line(knife, 3)],
        &[line(knife, 1), line(sharpener, 1), line(knife, 2)],
        &[line(knife, 3), line(sharpener, 2)],
    ] {
        assert_eq!(refused(press(other).await), conflict(CHECKOUT_KEY_USED), "{other:?}");
    }

    let off = SetSettings { active: false, ..saved };
    k.svc().save_product_set(Some((&set, 1)), &off, BY).await.unwrap();
    assert_eq!(press(&lines).await.unwrap(), o, "a repeat does not look at the sets");
    k.svc()
        .save_product_set(Some((&set, 2)), &SetSettings { active: true, ..off }, BY)
        .await
        .unwrap();
    assert_eq!(available(k.svc(), knife).await, 7, "held once");

    let twice = k.request(&lines, None, total);
    let (made, answer) = while_open(&k.s, &k.pool, (&who, &twice), (&who, &twice)).await;
    let answer = answer.unwrap();
    assert_eq!((answer.id.clone(), units(&answer)), (made, units(&o)));
    let twice = k.request(&lines, None, total);
    let (one, two) = tokio::join!(
        k.svc().checkout(who.clone(), twice.clone()),
        k.svc().checkout(who.clone(), twice)
    );
    assert_eq!(one.unwrap(), two.unwrap());
    assert_eq!(available(k.svc(), knife).await, 1);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_set_or_the_setting_changed_after_the_quote_never_costs_more_than_was_shown() {
    let Some(k) = Kit::new().await else { return };
    let (ids, set, saved) = k.with_set(10, &[30_000, 10_000]).await;
    let code = new_code(&k.s, &settings(20)).await;
    let who = user();
    let lines = [line(&ids[0], 1), line(&ids[1], 1)];
    let shown = k.request(&lines, None, 36_000);
    let with_code = k.request(&lines, Some(&code), 28_800);
    let unseen = || CheckoutRequest {
        key: unique("k-"),
        shown_total: None,
        ..shown.clone()
    };
    let press = |r: &CheckoutRequest| k.svc().checkout(who.clone(), r.clone());
    let save = |revision, percent, active| {
        let changed = SetSettings {
            percent,
            active,
            ..saved.clone()
        };
        let (svc, set) = (k.svc(), &set);
        async move { svc.save_product_set(Some((set, revision)), &changed, BY).await.unwrap() }
    };
    save(1, 5, true).await;
    assert_eq!(refused(press(&shown).await), conflict(CHECKOUT_TOTAL_CHANGED));
    save(2, 10, false).await;
    assert_eq!(refused(press(&shown).await), conflict(CHECKOUT_TOTAL_CHANGED));
    let o = press(&unseen()).await.unwrap();
    assert_eq!((o.total, o.sets.len()), (40_000, 0), "the price in force");
    save(3, 10, true).await;
    let o = press(&unseen()).await.unwrap();
    assert_eq!((o.total, o.sets.len()), (36_000, 1), "the price in force");

    k.set_word("one_of_them").await;
    assert_eq!(refused(press(&with_code).await), conflict(CHECKOUT_TOTAL_CHANGED));
    k.set_word("both").await;
    assert_eq!(press(&with_code).await.unwrap().total, 28_800);
    sqlx::query("UPDATE store.code_with_sets SET word = 'a_newer_word'")
        .execute(&k.pool)
        .await
        .unwrap();
    assert_eq!(press(&unseen()).await.unwrap_err().status, Status::Internal);
    assert_eq!(
        press(&with_code).await.unwrap().total,
        28_800,
        "a repeat reads no setting"
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sets_are_read_after_the_products_are_locked_and_wait_for_no_edit() {
    let Some(k) = Kit::new().await else { return };
    let (ids, set, saved) = k.with_set(10, &[30_000, 10_000]).await;
    let who = user();
    let lines = [line(&ids[0], 1), line(&ids[1], 1)];
    let shown = k.request(&lines, None, 36_000);

    let mut selling = k.pool.begin().await.unwrap();
    let holder = pid(&mut selling).await;
    sqlx::query("SELECT 1 FROM store.products WHERE id = $1 FOR NO KEY UPDATE")
        .bind(&ids[0])
        .execute(&mut *selling)
        .await
        .unwrap();
    let waiting = tokio::spawn({
        let (svc, who, r) = (k.svc().clone(), who.clone(), shown.clone());
        async move { svc.checkout(who, r).await }
    });
    wait_blocked_by(&k.pool, holder).await;
    let off = SetSettings {
        active: false,
        ..saved.clone()
    };
    k.svc().save_product_set(Some((&set, 1)), &off, BY).await.unwrap();
    selling.rollback().await.unwrap();
    assert_eq!(refused(waiting.await.unwrap()), conflict(CHECKOUT_TOTAL_CHANGED));
    k.svc().save_product_set(Some((&set, 2)), &saved, BY).await.unwrap();

    let mut editing = k.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM store.product_sets WHERE id = $1 FOR UPDATE")
        .bind(&set)
        .execute(&mut *editing)
        .await
        .unwrap();
    let made = k.svc().checkout(who, shown);
    let made = tokio::time::timeout(std::time::Duration::from_secs(10), made).await;
    assert_eq!(made.expect("no lock on a set").unwrap().sets.len(), 1);
    editing.rollback().await.unwrap();
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_split_order_is_charged_told_and_refunded_by_the_price_of_each_piece() {
    let Some(k) = Kit::new().await else { return };
    fake(k.svc(), &k.pool);
    let (ids, ..) = k.with_set(10, &[5_000, 1_000]).await;
    let lines = [line(&ids[0], 3), line(&ids[1], 1)];
    let total = 4_500 + 2 * 5_000 + 900 + PRICE;
    let paid = || async {
        let who = user();
        let (_, o) = k.bought(&who, &lines, None).await;
        assert_eq!(o.total, total);
        let id = o.id.clone();
        k.svc().begin_payment(who, id, "fake".into(), None, None).await.unwrap();
        let charged: i64 = sqlx::query_scalar("SELECT amount FROM store.fake_sessions WHERE order_id = $1")
            .bind(&o.id)
            .fetch_one(&k.pool)
            .await
            .unwrap();
        assert_eq!(charged, total);
        let fact = payment(&o);
        assert_eq!(k.svc().mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
        (o, fact)
    };

    let (o, _) = paid().await;
    let told = paid_event(&k.pool, &o.id).await;
    let sold: Vec<_> = told.lines.iter().map(|l| (l.index, l.quantity, l.unit_price)).collect();
    assert_eq!(
        (told.total, sold),
        (total, vec![(0, 1, 4_500), (1, 2, 5_000), (2, 1, 900)])
    );
    assert_eq!(available(k.svc(), &ids[0]).await, 7);
    for (pieces, amount) in [
        (&[(0, 1)][..], 4_501),
        (&[(1, 1)], 5_001),
        (&[(0, 2)], 4_500),
        (&[(1, 3)], 5_000),
    ] {
        let above = k.svc().request_partial_refund(&ask(&o, pieces, amount, 0)).await;
        assert_eq!(status(above), Status::Conflict, "{pieces:?}");
    }
    asked(&k.s, &ask(&o, &[(1, 1)], 5_000, 0)).await;
    asked(&k.s, &ask(&o, &[(0, 1), (1, 1), (2, 1)], 10_400, PRICE)).await;
    let more = k.svc().request_partial_refund(&ask(&o, &[], 1, 0)).await;
    assert_eq!(status(more), Status::Conflict, "nothing is left");

    let (_, fact) = paid().await;
    k.svc().request_refund_payment("fake", &fact.payment_ref).await.unwrap();
    let refunded: i64 = sqlx::query_scalar("SELECT amount FROM store.payment_jobs WHERE kind = 'refund' AND ref = $1")
        .bind(&fact.payment_ref)
        .fetch_one(&k.pool)
        .await
        .unwrap();
    assert_eq!(refunded, total);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_process_reads_the_sets_of_an_order_and_nothing_new_on_one_without() {
    let Some(k) = Kit::new().await else { return };
    let (ids, set, saved) = k.with_set(10, &[30_000, 10_000]).await;
    let (front, orders, running) = over_edge(k.svc()).await;
    let who = user();
    let press = |lines: Vec<CartLine>, shown| {
        front.start_checkout(
            who.clone(),
            lines,
            unique("k-"),
            Some(k.s.courier.clone()),
            Some(shown),
            None,
            None,
            None,
        )
    };
    let split = press(vec![line(&ids[0], 2), line(&ids[1], 1)], 66_000).await.unwrap();
    let plain = press(vec![line(&ids[0], 2)], 60_000).await.unwrap();
    let changed = SetSettings {
        name_pl: "Inny".into(),
        percent: 50,
        ..saved.clone()
    };
    k.svc().save_product_set(Some((&set, 1)), &changed, BY).await.unwrap();
    for want in [&split, &plain] {
        assert_eq!(orders.find_order(want.id.clone()).await.unwrap().as_ref(), Some(want));
        assert_eq!(&order(k.svc(), &want.id).await, want);
    }
    let told = &split.sets[0];
    assert_eq!(
        (&told.id, told.percent, told.times, told.taken_off),
        (&set, 10, 1, 4_000)
    );
    assert_eq!(told.name.pl.as_deref(), Some(saved.name_pl.as_str()));
    assert_eq!(split.lines[0].price_before_set, Some(30_000));

    let wire = serde_json::to_value(&plain).unwrap();
    assert!(wire.get("sets").is_none());
    assert!(["set", "price_before_set", "list_price"]
        .iter()
        .all(|f| wire["lines"][0].get(f).is_none()));
    let rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM store.order_sets WHERE order_id = $1) \
              + (SELECT count(*) FROM store.order_line_sets WHERE order_id = $1)",
    )
    .bind(&plain.id)
    .fetch_one(&k.pool)
    .await
    .unwrap();
    assert_eq!(rows, 0);
    running.close();
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_orders_page_shows_the_sets_and_the_price_of_a_piece_before_them() {
    let Some(k) = Kit::new().await else { return };
    let (ids, _, _) = k.with_set(10, &[40_000, 10_000]).await;
    let code = new_code(&k.s, &settings(20)).await;
    let lines = [line(&ids[0], 1), line(&ids[1], 1)];
    let (_, o) = k.bought(&user(), &lines, Some(&code)).await;

    let a = admin(k.svc(), &k.pool, None);
    let body = a
        .panel(query("orders.queue", Some(&o.id), Some("pending")))
        .await
        .unwrap();
    let queue = match body.primitive {
        Primitive::WorkQueue(queue) => queue,
        other => panic!("expected a work queue, got {other:?}"),
    };
    let total = &queue.items[0].cells[5];
    let shown: Vec<&str> = total.more.iter().map(|c| c.value.as_str()).collect();
    assert!(shown[0].starts_with("lines 360.00"), "{shown:?}");
    assert!(shown[1].starts_with("list 500.00"), "{shown:?}");
    assert!(
        shown[2].starts_with("set ") && shown[2].contains("-10% × 1: 50.00 XTS off"),
        "{shown:?}"
    );
    assert!(
        shown[3].starts_with(&code) && shown[3].contains("-20%: 90.00 XTS off"),
        "{shown:?}"
    );
    // Each line in the set from its price before it, then each line the code lowered from its price in the set.
    let changes: Vec<&str> = (4..shown.len())
        .map(|at| shown[at].rsplit_once(": ").unwrap().1)
        .collect();
    let amounts: Vec<String> = changes.iter().map(|c| c.replace(" XTS", "")).collect();
    assert_eq!(
        amounts,
        [
            "400.00 -> 360.00",
            "100.00 -> 90.00",
            "360.00 -> 288.00",
            "90.00 -> 72.00"
        ],
        "{shown:?}"
    );
    drop(a);
    k.close().await;
}
