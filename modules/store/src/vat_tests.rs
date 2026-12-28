use opsapi::Identity;
use sqlx::PgPool;
use storeapi::{CartLine, CartQuote, Order, VatBreakdown, VatOfRate, MAX_CART_LINES, MAX_LINE_QUANTITY, MAX_PRICE};
use testdb::test_pool;

use super::{breakdown, Taxed};
use crate::checkout_code_tests::{cart, quote};
use crate::delivery::tests::{settings as method_settings, CURRENCY};
use crate::delivery::MethodSettings;
use crate::order_delivery::tests::{shop, Shop, PRICE};
use crate::order_tests::{level, line, order, user};
use crate::product_sets::tests as sets;
use crate::promo_codes::tests::{add, settings as code_settings};
use crate::tests::{decl, drop_database, id_of, own_database};

/// A rate, its net and its VAT.
type Told = (u32, i64, i64);

/// `rates` as rate, net and VAT; the gross amounts and the sums follow from them.
fn told(rates: &[Told]) -> Option<VatBreakdown> {
    Some(VatBreakdown {
        net: rates.iter().map(|r| r.1).sum(),
        vat: rates.iter().map(|r| r.2).sum(),
        gross: rates.iter().map(|r| r.1 + r.2).sum(),
        rates: rates
            .iter()
            .map(|&(rate_bp, net, vat)| VatOfRate {
                rate_bp,
                net,
                vat,
                gross: net + vat,
            })
            .collect(),
    })
}

#[test]
fn the_net_is_rounded_half_up_on_the_sum_of_a_rate() {
    let cases: [(&[Taxed], &[Told]); 8] = [
        (&[(Some(2_300), 1_230)], &[(2_300, 1_000, 230)]),
        // 81.30 and 81.63 in units of one.
        (&[(Some(2_300), 100)], &[(2_300, 81, 19)]),
        (&[(Some(2_250), 100)], &[(2_250, 82, 18)]),
        // Exactly a half.
        (&[(Some(10_000), 1)], &[(10_000, 1, 0)]),
        // Rounded one by one the three would be 3 net.
        (&[(Some(10_000), 1); 3], &[(10_000, 2, 1)]),
        (&[(Some(0), 999)], &[(0, 999, 0)]),
        (&[(Some(500), 0)], &[(500, 0, 0)]),
        (
            &[(Some(0), 7), (Some(2_300), 123), (Some(800), 108), (Some(2_300), 123)],
            &[(2_300, 200, 46), (800, 100, 8), (0, 7, 0)],
        ),
    ];
    for (lines, want) in cases {
        assert_eq!(breakdown(lines.iter().copied(), None), told(want), "{lines:?}");
    }
    let most = MAX_PRICE * MAX_LINE_QUANTITY;
    let largest = breakdown(
        vec![(Some(10_000), most); MAX_CART_LINES],
        Some((Some(10_000), MAX_PRICE)),
    );
    let half = (most * MAX_CART_LINES as i64 + MAX_PRICE) / 2;
    assert_eq!(largest, told(&[(10_000, half, half)]));
}

#[test]
fn one_unknown_rate_leaves_the_breakdown_out_unless_it_is_of_a_free_delivery() {
    let known = (Some(2_300), 1_230);
    assert_eq!(breakdown([known, (None, 1)], None), None);
    assert_eq!(breakdown([known], Some((None, 1))), None);
    let goods = told(&[(2_300, 1_000, 230)]);
    assert_eq!(breakdown([known], Some((None, 0))), goods);
    assert_eq!(
        breakdown([known], Some((Some(500), 0))),
        goods,
        "a free delivery is in no rate"
    );
    let both = told(&[(2_300, 1_000, 230), (0, 1_900, 0)]);
    assert_eq!(breakdown([known], Some((Some(0), 1_900))), both);
}

/// A shop in a database of its own; its courier costs `PRICE`, nothing from 20000 on, and has no rate yet.
pub(crate) struct Kit {
    shared: PgPool,
    database: String,
    pub(crate) pool: PgPool,
    pub(crate) s: Shop,
}

impl Kit {
    pub(crate) async fn new() -> Option<Kit> {
        let shared = test_pool().await?;
        let (database, pool) = own_database(&shared).await;
        let s = shop(&pool).await;
        Some(Kit {
            shared,
            database,
            pool,
            s,
        })
    }

    pub(crate) async fn close(self) {
        drop(self.s);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    /// Declares the product, again with another price or rate when it exists.
    pub(crate) async fn product(&self, external_ref: &str, price: i64, vat_rate_bp: Option<u32>) -> String {
        let mut d = decl(external_ref, price);
        d.offer.currency = CURRENCY.into();
        d.vat_rate_bp = vat_rate_bp;
        let svc = self.s.svc();
        svc.upsert_products("feed".into(), vec![d]).await.unwrap();
        svc.set_stock("feed".into(), vec![level(external_ref, 100, 1)], Vec::new())
            .await
            .unwrap();
        id_of(&self.pool, "feed", external_ref).await
    }

    pub(crate) async fn courier_rate(&self, revision: u64, vat_rate_bp: Option<i64>) {
        let settings = MethodSettings {
            vat_rate_bp,
            ..method_settings(PRICE)
        };
        self.s.save(&self.s.courier, Some(revision), &settings).await;
    }

    async fn quote(&self, lines: &[CartLine], code: Option<&str>) -> CartQuote {
        quote(&self.s, lines, code, Some(&self.s.courier)).await.unwrap()
    }

    /// The order of the cart, whose breakdown is that of its quote and sums to its total.
    async fn bought(&self, who: &Identity, lines: &[CartLine], code: Option<&str>) -> Order {
        let quoted = self.quote(lines, code).await;
        let request = cart(lines, code, Some(&self.s.courier), quoted.total);
        let o = self.s.svc().checkout(who.clone(), request).await.unwrap();
        assert_eq!(o.vat, quoted.vat);
        if let Some(vat) = &o.vat {
            assert_eq!((vat.gross, vat.net + vat.vat), (o.total, o.total));
        }
        o
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quote_and_its_order_tell_the_vat_and_the_order_keeps_its_rates() {
    let Some(k) = Kit::new().await else { return };
    k.courier_rate(1, Some(2_300)).await;
    let lamp = k.product("lamp", 1_230, Some(2_300)).await;
    let book = k.product("book", 1_050, Some(500)).await;
    let lines = [line(&lamp, 2), line(&book, 1)];

    let goods = quote(&k.s, &lines, None, None).await.unwrap();
    assert_eq!(goods.delivery, None);
    assert_eq!(
        goods.vat,
        told(&[(2_300, 2_000, 460), (500, 1_000, 50)]),
        "the products only"
    );
    // The courier's 1900 and the lamps' 2460 are one sum.
    let want = told(&[(2_300, 3_545, 815), (500, 1_000, 50)]);
    let o = k.bought(&user(), &lines, None).await;
    assert_eq!(o.vat, want);

    k.product("lamp", 1_230, Some(800)).await;
    k.product("book", 1_050, None).await;
    k.courier_rate(2, Some(0)).await;
    assert_eq!(k.quote(&lines, None).await.vat, None, "the book has no rate now");
    let lamps = k.quote(&lines[..1], None).await;
    assert_eq!(lamps.vat, told(&[(800, 2_278, 182), (0, PRICE, 0)]));
    assert_eq!(order(k.s.svc(), &o.id).await.vat, want, "the order keeps its rates");

    // What an order made before the rates were kept has.
    for table in ["order_line_vat_rates", "order_delivery_vat_rates"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM store.{table}")))
            .execute(&k.pool)
            .await
            .unwrap();
    }
    let before = order(k.s.svc(), &o.id).await;
    assert_eq!(before, Order { vat: None, ..o });
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_rate_leaves_the_vat_out_and_a_free_delivery_needs_none() {
    let Some(k) = Kit::new().await else { return };
    let who = user();
    let lamp = k.product("lamp", 1_230, Some(2_300)).await;
    let zero = k.product("zero", 500, Some(0)).await;
    let unknown = k.product("unknown", 1_000, None).await;

    let o = k.bought(&who, &[line(&lamp, 1)], None).await;
    assert_eq!(
        (o.delivery.unwrap().price, o.vat),
        (PRICE, None),
        "the courier has no rate"
    );
    let o = k.bought(&who, &[line(&lamp, 20)], None).await;
    assert_eq!(o.delivery.unwrap().price, 0);
    assert_eq!(o.vat, told(&[(2_300, 20_000, 4_600)]));

    k.courier_rate(1, Some(0)).await;
    let o = k.bought(&who, &[line(&zero, 1)], None).await;
    assert_eq!(o.vat, told(&[(0, 500 + PRICE, 0)]), "a rate of 0 is known");
    let mixed = [line(&lamp, 1), line(&unknown, 1)];
    assert_eq!(k.bought(&who, &mixed, None).await.vat, None);
    let wire = serde_json::to_value(k.quote(&mixed, None).await).unwrap();
    assert!(wire.get("vat").is_none(), "{wire}");

    // A courier whose rate is taken away has none again.
    k.courier_rate(2, None).await;
    assert_eq!(k.quote(&[line(&lamp, 1)], None).await.vat, None);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_split_by_a_set_and_lowered_by_a_code_is_taxed_as_paid() {
    let Some(k) = Kit::new().await else { return };
    k.courier_rate(1, Some(2_300)).await;
    let knife = k.product("knife", 1_000, Some(2_300)).await;
    let book = k.product("book", 2_000, Some(500)).await;
    sets::add(k.s.svc(), &sets::settings(10, &[&[&knife], &[&book]])).await;
    add(k.s.svc(), "TENTH", &code_settings(10)).await;

    let lines = [line(&knife, 3), line(&book, 1)];
    let o = k.bought(&user(), &lines, Some("TENTH")).await;
    let mut paid: Vec<(i64, i64)> = o.lines.iter().map(|l| (l.quantity, l.unit_price)).collect();
    paid.sort_unstable();
    assert_eq!(paid, [(1, 810), (1, 1_620), (2, 900)]);
    // 2610 of the knives with the courier's 1900, and 1620 of the book.
    assert_eq!(o.vat, told(&[(2_300, 3_667, 843), (500, 1_543, 77)]));
    k.close().await;
}
