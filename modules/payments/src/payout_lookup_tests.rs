//! What is given out of payouts, over the test database.

use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::test_support::{migrated, unique};
use paymentsapi::{PayoutCharge, PayoutLineKind, PayoutReason, PayoutState};

/// A payout with `lines` lines of 5 each, whose columns are as `state` says: the state, and the other columns.
async fn payout(pool: &PgPool, state: &str, lines: i32) -> String {
    let id = unique(pool).await;
    let columns = match state {
        "reading" => "'reading', 'not_adding_up', 'words', NULL, NULL",
        "closed" => "'closed', NULL, NULL, '2027-01-30T10:00:00Z', NULL",
        "failed" => "'failed', NULL, NULL, NULL, '2027-01-31T10:00:00Z'",
        _ => "'failed', NULL, NULL, '2027-01-30T10:00:00Z', '2027-01-31T10:00:00Z'",
    };
    let insert = format!(
        "INSERT INTO payments.payouts (id, provider, account, mode, payout_ref, currency, net, arrives_on, \
                                       state, reason, detail, closed_at, failed_at) \
         SELECT v.id, v.id, 'a', 'live', 'po1', 'PLN', -7, '2027-01-31', {columns} FROM (SELECT $1::text AS id) v"
    );
    sqlx::query(sqlx::AssertSqlSafe(insert))
        .bind(&id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO payments.payout_lines (payout_id, line_ref, reading, kind, provider_kind, amount, fee, net, made_at) \
         SELECT $1, 'l' || n, 1, 'fee', 'words', 5, 0, 5, '2027-01-29T10:00:00Z' FROM generate_series(1, $2) n ORDER BY n",
    )
    .bind(&id)
    .bind(lines)
    .execute(pool)
    .await
    .unwrap();
    id
}

fn lookup(pool: &PgPool) -> PayoutLookup {
    PayoutLookup {
        registry: Arc::new(Registry::built_in(pool.clone(), None)),
    }
}

async fn page(lookup: &PayoutLookup, id: &str, after: Option<i64>, limit: u32) -> PayoutLinePage {
    match lookup.payout_lines(id.to_owned(), after, limit).await.unwrap() {
        PayoutLinesAnswer::Lines(page) => page,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_payout_is_shown_with_its_state_and_reason_and_an_unknown_one_is_none() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let lookup = lookup(&pool);
    let id = payout(&pool, "reading", 0).await;
    let expected = Payout {
        id: id.clone(),
        provider: id.clone(),
        reference: "po1".into(),
        currency: "PLN".into(),
        net: -7,
        arrives_on: "2027-01-31".into(),
        state: PayoutState::Reading,
        reason: Some(PayoutReason::NotAddingUp),
        detail: Some("words".into()),
        closed_at: None,
        failed_at: None,
    };
    assert_eq!(lookup.payout(id).await.unwrap(), Some(expected));
    let id = payout(&pool, "failed after closed", 0).await;
    let read = lookup.payout(id).await.unwrap().unwrap();
    assert_eq!((read.state, read.reason), (PayoutState::Failed, None));
    assert_eq!(read.closed_at.as_deref(), Some("2027-01-30T10:00:00.000Z"));
    assert_eq!(read.failed_at.as_deref(), Some("2027-01-31T10:00:00.000Z"));

    for id in [unique(&pool).await, "po1".to_owned(), "\0".to_owned()] {
        assert_eq!(lookup.payout(id.clone()).await.unwrap(), None);
        let lines = lookup.payout_lines(id, None, 10).await.unwrap();
        assert_eq!(lines, PayoutLinesAnswer::NoSuchPayout);
    }
}

/// Half read, or failed before it had closed: "not reading" is not enough.
#[tokio::test]
async fn lines_are_given_only_of_a_payout_that_has_closed() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let lookup = lookup(&pool);
    for state in ["reading", "failed"] {
        let id = payout(&pool, state, 2).await;
        let lines = lookup.payout_lines(id, None, 10).await.unwrap();
        assert_eq!(lines, PayoutLinesAnswer::NotClosed, "{state}");
    }
    for state in ["closed", "failed after closed"] {
        let id = payout(&pool, state, 2).await;
        assert_eq!(page(&lookup, &id, None, 10).await.lines.len(), 2, "{state}");
    }
    let empty = payout(&pool, "closed", 0).await;
    let none = PayoutLinePage {
        lines: Vec::new(),
        next: None,
    };
    assert_eq!(page(&lookup, &empty, None, 10).await, none);
}

#[tokio::test]
async fn lines_come_in_pages_without_a_gap_and_a_line_names_its_charge() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let lookup = lookup(&pool);
    let other = payout(&pool, "closed", 3).await;
    let id = payout(&pool, "closed", MAX_PAYOUT_LINES as i32 + 1).await;
    let all: Vec<String> = (1..=MAX_PAYOUT_LINES + 1).map(|n| format!("l{n}")).collect();
    // The limit asked for, and the sizes of the pages that come.
    for (limit, sizes) in [(u32::MAX, vec![200, 1]), (200, vec![200, 1]), (67, vec![67, 67, 67])] {
        let (mut after, mut got, mut came) = (None, Vec::new(), Vec::new());
        loop {
            let page = page(&lookup, &id, after, limit).await;
            came.push(page.lines.len());
            got.extend(page.lines.into_iter().map(|line| line.reference));
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!((came, &got), (sizes, &all), "{limit}");
    }
    assert_eq!(page(&lookup, &other, None, 0).await.lines.len(), 1);

    sqlx::query(
        "UPDATE payments.payout_lines SET kind = 'refund', own_amount = 9, own_currency = 'EUR', payment_ref = 'pay', \
                refund_ref = 're', charge_id = 'c', charge_caller = 'store', charge_key = 'k' \
          WHERE payout_id = $1 AND line_ref = 'l2'",
    )
    .bind(&other)
    .execute(&pool)
    .await
    .unwrap();
    let plain = PayoutLine {
        reference: "l1".into(),
        kind: PayoutLineKind::Fee,
        provider_kind: "words".into(),
        amount: 5,
        fee: 0,
        net: 5,
        own_amount: None,
        own_currency: None,
        payment_ref: None,
        refund_ref: None,
        charge: None,
        made_at: "2027-01-29T10:00:00.000Z".into(),
    };
    let of_charge = PayoutLine {
        reference: "l2".into(),
        kind: PayoutLineKind::Refund,
        own_amount: Some(9),
        own_currency: Some("EUR".into()),
        payment_ref: Some("pay".into()),
        refund_ref: Some("re".into()),
        charge: Some(PayoutCharge {
            id: "c".into(),
            caller: "store".into(),
            key: "k".into(),
        }),
        ..plain.clone()
    };
    assert_eq!(page(&lookup, &other, None, 2).await.lines, [plain, of_charge]);
}
