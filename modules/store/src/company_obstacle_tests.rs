use companiesapi::OrderLimit;
use opsapi::Status;
use storeapi::{CompanyObstacle, CompanyOrderLimit, COMPANY_OVER_LIMIT};

use super::{judge, Obstacle};
use crate::vat::Unrated;

fn limit(amount: i64, currency: &str) -> OrderLimit {
    OrderLimit {
        amount,
        currency: currency.into(),
    }
}

fn over(amount: i64, currency: &str) -> Option<Obstacle> {
    Some(Obstacle::OverLimit(CompanyOrderLimit {
        amount,
        currency: currency.into(),
    }))
}

#[test]
fn an_order_is_over_the_limit_by_the_net_total_of_its_vat_breakdown() {
    // Each line alone is 81 net, both together 163.
    let lines = [(Some(2_300), 100), (Some(2_300), 100)];
    let courier = Some((Some(2_300), 1_900));
    let judged = |l: Option<OrderLimit>, delivery| judge(l.as_ref(), "PLN", &lines, delivery).1;

    assert_eq!(judged(Some(limit(163, "PLN")), None), None, "at the limit");
    assert_eq!(judged(Some(limit(162, "PLN")), None), over(162, "PLN"));
    assert_eq!(judged(Some(limit(163, "PLN")), courier), over(163, "PLN"));
    assert_eq!(judged(Some(limit(1_707, "PLN")), courier), None);
    assert_eq!(judged(Some(limit(1_706, "PLN")), courier), over(1_706, "PLN"));
    assert_eq!(
        judged(Some(limit(163, "PLN")), Some((None, 0))),
        None,
        "a free delivery"
    );
    assert_eq!(judged(Some(limit(1_000_000, "EUR")), None), over(1_000_000, "EUR"));
    assert_eq!(judged(None, courier), None, "no limit");
}

#[test]
fn an_unknown_rate_is_told_before_the_limit() {
    let (vat, obstacle) = judge(
        Some(&limit(1, "EUR")),
        "PLN",
        &[(Some(0), 5), (None, 5)],
        Some((None, 7)),
    );
    assert_eq!(vat, None);
    let unrated = Unrated {
        lines: vec![1],
        delivery: true,
    };
    assert_eq!(obstacle, Some(Obstacle::VatUnknown(unrated)));
}

#[test]
fn the_quote_and_the_refusal_carry_the_limit() {
    let told = over(162, "PLN").unwrap().told(&[]);
    let want = CompanyObstacle {
        reason: COMPANY_OVER_LIMIT.into(),
        lines: Vec::new(),
        delivery: false,
        limit: Some(CompanyOrderLimit {
            amount: 162,
            currency: "PLN".into(),
        }),
    };
    assert_eq!(told, want);
    let e = over(162, "PLN").unwrap().into_error();
    assert_eq!(e.status, Status::Conflict);
    assert!(e.msg.starts_with("company_over_limit: 162 PLN: "), "{}", e.msg);
}
