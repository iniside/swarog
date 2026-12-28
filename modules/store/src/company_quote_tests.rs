use opsapi::{Error, Identity, Status};
use storeapi::{
    CartLine, CodeRefusal, CompanyObstacle, CompanyOrderLimit, CompanyQuote, CompanyQuoteLine, VatBreakdown, VatOfRate,
    CODE_NOT_FOR_COMPANY, COMPANY_NOT_ALLOWED, COMPANY_NO_ANSWER, COMPANY_OVER_LIMIT, COMPANY_VAT_UNKNOWN,
};

use crate::company_prices::tests::{told, Kit, BUYER, COMPANY, OTHER};
use crate::delivery::tests::settings as method_settings;
use crate::delivery::{MethodSaved, MethodSettings};
use crate::order_tests::line;
use crate::product_sets::tests as sets;
use crate::promo_codes::tests::{add, settings as code_settings};

const COURIER: i64 = 1_900;

impl Kit {
    async fn asked(
        &self,
        who: &str,
        company: &str,
        lines: &[CartLine],
        code: Option<&str>,
        method: Option<&str>,
    ) -> Result<CompanyQuote, Error> {
        let (code, method) = (code.map(Into::into), method.map(Into::into));
        self.svc
            .quote_company_cart(Identity::user(who), company.into(), lines.to_vec(), code, method, None)
            .await
    }

    async fn quote(&self, lines: &[CartLine], method: Option<&str>) -> CompanyQuote {
        self.asked(BUYER, COMPANY, lines, None, method).await.unwrap()
    }

    /// A courier, free from a sum of 20000.
    async fn courier(&self, revision: Option<u64>, vat_rate_bp: Option<i64>) {
        let settings = MethodSettings {
            currency: "PLN".into(),
            vat_rate_bp,
            ..method_settings(COURIER)
        };
        let saved = self
            .svc
            .save_delivery_method("courier", revision, &settings, "tester")
            .await;
        assert_eq!(saved.unwrap(), MethodSaved::Saved);
    }
}

fn obstacle(lines: &[u32], delivery: bool) -> Option<CompanyObstacle> {
    Some(CompanyObstacle {
        reason: COMPANY_VAT_UNKNOWN.into(),
        lines: lines.to_vec(),
        delivery,
        limit: None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_pays_the_prices_of_its_list_without_sets_and_codes() {
    let Some(k) = Kit::new().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lid = k.product("lid", 500, Some(800)).await;
    k.courier(None, Some(2_300)).await;
    k.feed(1, "7", "PLN", &[("pan", 5, 1_107), ("lid", 1, 900)]).await;
    k.assign(Some("7")).await;
    sets::add(&k.svc, &sets::settings(10, &[&[&pan], &[&lid]])).await;
    add(&k.svc, "TENTH", &code_settings(10)).await;

    let lines = [line(&pan, 3), line(OTHER, 1), line(&pan, 2)];
    let of = |quantity: i64, net_total| CompanyQuoteLine {
        product_id: pan.clone(),
        quantity,
        public_price: 1_230,
        unit_price: 1_107,
        total: quantity * 1_107,
        net_price: Some(900),
        net_total: Some(net_total),
    };
    let vat = VatOfRate {
        rate_bp: 2_300,
        net: 6_045,
        vat: 1_390,
        gross: 7_435,
    };
    let want = CompanyQuote {
        currency: "PLN".into(),
        lines: vec![of(3, 2_700), of(2, 1_800)],
        left_out: vec![1],
        products_total: 5_535,
        delivery: Some(COURIER),
        delivery_net: Some(1_545),
        total: 7_435,
        refusal: None,
        obstacle: None,
        approval: None,
        vat: Some(VatBreakdown {
            net: 6_045,
            vat: 1_390,
            gross: 7_435,
            rates: vec![vat],
        }),
    };
    assert_eq!(k.quote(&lines, Some("courier")).await, want);
    let coded = k
        .asked(BUYER, COMPANY, &lines, Some("tenth"), Some("courier"))
        .await
        .unwrap();
    let refusal = Some(CodeRefusal {
        reason: CODE_NOT_FOR_COMPANY.into(),
        least: None,
    });
    assert_eq!(coded, CompanyQuote { refusal, ..want });

    let four = k.quote(&[line(&pan, 4)], None).await;
    assert_eq!((four.total, four.delivery, four.delivery_net), (4 * 1_230, None, None));

    // A set lowers this cart for everybody else.
    let set = [line(&pan, 1), line(&lid, 1)];
    let public = k.svc.quote_cart(set.to_vec(), None, None).await.unwrap();
    assert_eq!((public.sets.len(), public.total), (1, 1_557));
    assert_eq!(k.quote(&set, None).await.total, 1_730);

    // Free from 20000 at the prices of the company, not at the public ones.
    let many = [line(&pan, 17)];
    let public = k
        .svc
        .quote_cart(many.to_vec(), None, Some("courier".into()))
        .await
        .unwrap();
    assert_eq!((public.total, public.delivery), (17 * 1_230, Some(0)));
    let quote = k.quote(&many, Some("courier")).await;
    assert_eq!((quote.products_total, quote.delivery), (17 * 1_107, Some(COURIER)));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_or_a_paid_delivery_without_a_rate_is_in_the_way() {
    let Some(k) = Kit::new().await else { return };
    let pan = k.product("pan", 1_230, Some(0)).await;
    let lid = k.product("lid", 500, None).await;
    k.courier(None, None).await;

    let lines = [line(OTHER, 1), line(&pan, 1), line(&lid, 2)];
    let quote = k.quote(&lines, Some("courier")).await;
    assert_eq!(
        quote.obstacle,
        obstacle(&[2], true),
        "the places in the cart as it was asked"
    );
    assert_eq!(
        (quote.vat, quote.delivery_net, quote.total),
        (None, None, 2_230 + COURIER)
    );
    assert_eq!(
        (quote.lines[0].net_price, quote.lines[1].net_price),
        (Some(1_230), None)
    );

    let paid = k.quote(&[line(&pan, 1)], Some("courier")).await;
    assert_eq!(paid.obstacle, obstacle(&[], true));
    let free = k.quote(&[line(&pan, 17)], Some("courier")).await;
    assert_eq!(
        (free.obstacle, free.delivery_net),
        (None, Some(0)),
        "a free delivery needs no rate"
    );
    assert!(free.vat.is_some());
    k.courier(Some(1), Some(0)).await;
    assert_eq!(k.quote(&[line(&pan, 1)], Some("courier")).await.obstacle, None);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quote_over_the_limit_of_the_buyer_says_so_with_the_limit() {
    let Some(k) = Kit::new().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lid = k.product("lid", 500, None).await;
    k.courier(None, Some(2_300)).await;
    let one = [line(&pan, 1)];
    let over = |amount: i64, currency: &str| {
        Some(CompanyObstacle {
            reason: COMPANY_OVER_LIMIT.into(),
            lines: Vec::new(),
            delivery: false,
            limit: Some(CompanyOrderLimit {
                amount,
                currency: currency.into(),
            }),
        })
    };
    let free = k.quote(&one, Some("courier")).await;
    let net = free.vat.as_ref().unwrap().net;
    assert_eq!((net, &free.obstacle), (2_545, &None), "no limit");

    k.companies.limit(Some((net, "PLN")));
    assert_eq!(k.quote(&one, Some("courier")).await, free, "at the limit");
    k.companies.limit(Some((net - 1, "PLN")));
    let want = CompanyQuote {
        obstacle: over(net - 1, "PLN"),
        ..free
    };
    assert_eq!(k.quote(&one, Some("courier")).await, want, "the prices stay");
    assert_eq!(k.quote(&one, None).await.obstacle, None, "only the delivery crosses it");
    k.companies.limit(Some((1_000_000, "EUR")));
    assert_eq!(k.quote(&one, None).await.obstacle, over(1_000_000, "EUR"));

    let unrated = k.quote(&[line(&lid, 1)], None).await;
    assert_eq!(unrated.obstacle, obstacle(&[0], false), "the rate is told first");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_buyer_gets_a_quote_and_a_private_one_never_asks_companies() {
    let Some(k) = Kit::new().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    k.feed(1, "7", "PLN", &[("pan", 1, 984)]).await;
    k.assign(Some("7")).await;
    let lines = [line(&pan, 1)];
    assert_eq!(k.quote(&lines, None).await.total, 984);

    for (who, company) in [("bob", COMPANY), (BUYER, OTHER)] {
        let refused = told(k.asked(who, company, &lines, None, None).await);
        assert_eq!(refused, (Status::Forbidden, COMPANY_NOT_ALLOWED.into()));
    }
    *k.companies.fails.lock().unwrap() = Some(Error::unavailable("down"));
    let refused = told(k.asked(BUYER, COMPANY, &lines, None, None).await);
    assert_eq!(refused, (Status::Unavailable, COMPANY_NO_ANSWER.into()));
    let malformed = k.asked(BUYER, COMPANY, &[], None, None).await;
    assert_eq!(malformed.unwrap_err().status, Status::Invalid);

    let public = k.svc.quote_cart(lines.to_vec(), None, None).await.unwrap();
    assert_eq!((public.total, public.lines[0].list_price), (1_230, 1_230));
    k.close().await;
}
