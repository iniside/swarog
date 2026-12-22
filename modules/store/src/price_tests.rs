use std::time::Duration;

use sqlx::{PgConnection, PgPool};
use testdb::test_pool;

use crate::tests::{decl, id_of, service, unique, DB_LOCK};

/// What an offer says and when it was written.
#[derive(Clone, Copy)]
pub(super) struct Write<'a> {
    pub(super) at: &'a str,
    pub(super) price: i64,
    pub(super) currency: &'a str,
    pub(super) from: Option<&'a str>,
    pub(super) until: Option<&'a str>,
    pub(super) active: bool,
}

pub(super) fn price(at: &str, price: i64) -> Write<'_> {
    Write {
        at,
        price,
        currency: "PLN",
        from: None,
        until: None,
        active: true,
    }
}

pub(super) type Claim = (i64, String);

/// One product whose offer is written by SQL, so that the recorder runs at a chosen time.
pub(super) struct Subject {
    pool: PgPool,
    source: String,
    pub(super) id: String,
}

impl Subject {
    async fn new(pool: &PgPool, first: Write<'_>, recorded: bool) -> Subject {
        let source = unique("h");
        let mut tx = pool.begin().await.unwrap();
        let id: String = sqlx::query_scalar(
            "INSERT INTO store.products (source, external_ref, kind, title, description) \
             VALUES ($1, 'a', 'physical', 'A', '') RETURNING id",
        )
        .bind(&source)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        put(&mut tx, &id, first).await;
        if recorded {
            record(&mut tx, &id, first.at).await;
        }
        tx.commit().await.unwrap();
        Subject {
            pool: pool.clone(),
            source,
            id,
        }
    }

    pub(super) async fn created(pool: &PgPool, first: Write<'_>) -> Subject {
        Subject::new(pool, first, true).await
    }

    /// A product that was there before the recorder, whose first recorded write is `first`.
    async fn older(pool: &PgPool, first: Write<'_>) -> Subject {
        let s = Subject::new(pool, first, false).await;
        s.write(first).await;
        s
    }

    pub(super) async fn write(&self, w: Write<'_>) {
        let mut tx = self.pool.begin().await.unwrap();
        put(&mut tx, &self.id, w).await;
        record(&mut tx, &self.id, w.at).await;
        tx.commit().await.unwrap();
    }

    async fn retire(&self, at: &str) {
        sqlx::query("SELECT store.retire_product($1, 'a', $2::text::timestamptz)")
            .bind(&self.source)
            .bind(at)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// The stored claim: its lowest price and its start.
    pub(super) async fn claim(&self) -> Option<Claim> {
        sqlx::query_as(
            "SELECT lowest_price, to_char(starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') \
               FROM store.price_claims WHERE product_id = $1 AND ends_at = starts_at + interval '720 hours'",
        )
        .bind(&self.id)
        .fetch_optional(&self.pool)
        .await
        .unwrap()
    }

    pub(super) async fn rows(&self) -> i64 {
        rows(&self.pool, &self.id).await
    }
}

async fn put(tx: &mut PgConnection, id: &str, w: Write<'_>) {
    sqlx::query(
        "INSERT INTO store.offers (product_id, price, price_source, currency, available_from, available_until, active) \
         VALUES ($1, $2, 'fiat', $3, $4::text::timestamptz, $5::text::timestamptz, $6) \
         ON CONFLICT (product_id) DO UPDATE SET price = EXCLUDED.price, currency = EXCLUDED.currency, \
             available_from = EXCLUDED.available_from, available_until = EXCLUDED.available_until, \
             active = EXCLUDED.active",
    )
    .bind(id)
    .bind(w.price)
    .bind(w.currency)
    .bind(w.from)
    .bind(w.until)
    .bind(w.active)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE store.products SET retired_at = NULL WHERE id = $1")
        .bind(id)
        .execute(tx)
        .await
        .unwrap();
}

async fn record(tx: &mut PgConnection, id: &str, at: &str) {
    sqlx::query("SELECT store.record_prices(ARRAY[$1], $2::text::timestamptz)")
        .bind(id)
        .bind(at)
        .execute(tx)
        .await
        .unwrap();
}

async fn rows(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM store.price_history WHERE product_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The product's periods in order as `(price, on_sale, at_creation)`, once they are proven to be
/// one chain: each ends where the next begins and the last one is open.
async fn chain(pool: &PgPool, id: &str) -> Vec<(i64, bool, bool)> {
    let rows: Vec<(i64, bool, bool, bool)> = sqlx::query_as(
        "SELECT price, on_sale, at_creation, \
                ended_at IS NOT DISTINCT FROM lead(began_at) OVER (ORDER BY began_at) \
           FROM store.price_history WHERE product_id = $1 ORDER BY began_at",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap();
    assert!(rows.iter().all(|r| r.3), "the periods are not one chain: {rows:?}");
    rows.into_iter().map(|r| (r.0, r.1, r.2)).collect()
}

fn claim(lowest: i64, starts_at: &str) -> Option<Claim> {
    Some((lowest, starts_at.into()))
}

const JAN_10: &str = "2026-01-10T12:00:00Z";
const JAN_15: &str = "2026-01-15T12:00:00Z";
const JAN_20: &str = "2026-01-20T12:00:00Z";
const FEB_10: &str = "2026-02-10T12:00:00Z";
const MAR_20: &str = "2026-03-20T12:00:00Z";

#[tokio::test]
async fn each_further_cut_counts_its_own_30_days() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    assert_eq!(s.claim().await, None, "a first price reduces nothing");
    s.write(price(JAN_15, 80)).await;
    assert_eq!(s.claim().await, claim(100, JAN_15), "on sale for under 30 days");
    s.write(price(JAN_20, 60)).await;
    assert_eq!(s.claim().await, claim(80, JAN_20));
}

#[tokio::test]
async fn a_price_that_was_as_low_in_the_period_is_no_reduction() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    s.write(price(JAN_15, 200)).await;
    s.write(price(JAN_20, 100)).await;
    assert_eq!(s.claim().await, None);

    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    s.write(price("2026-01-20T08:00:00Z", 60)).await;
    assert_eq!(s.claim().await, claim(100, "2026-01-20T08:00:00Z"));
    s.write(price("2026-01-20T09:00:00Z", 70)).await;
    assert_eq!(s.claim().await, None, "the raise removes the claim of the cut");
}

#[tokio::test]
async fn the_period_starts_at_midnight_in_warsaw_on_the_30th_day_before() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    // Summer time began in between: the reduction is at +02:00, the period starts at +01:00.
    let cut = "2026-03-31T12:00:00Z";
    for (raised, want) in [
        ("2026-02-28T23:00:00Z", claim(100, cut)),
        ("2026-02-28T23:00:01Z", None),
    ] {
        let s = Subject::created(&pool, price(JAN_10, 50)).await;
        s.write(price(raised, 100)).await;
        s.write(price(cut, 80)).await;
        assert_eq!(s.claim().await, want, "50 applied until {raised}");
    }
}

#[tokio::test]
async fn a_product_older_than_the_recorder_waits_for_30_recorded_days() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    for (cut, want) in [("2026-02-09T12:00:00Z", None), (FEB_10, claim(100, FEB_10))] {
        let s = Subject::older(&pool, price(JAN_10, 100)).await;
        assert_eq!(chain(&pool, &s.id).await, [(100, true, false)]);
        s.write(price(cut, 80)).await;
        assert_eq!(s.claim().await, want, "cut on {cut}");
    }
}

#[tokio::test]
async fn a_claim_starts_when_the_window_opens() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let opens = "2026-02-10T09:00:00Z";
    let waiting = |at, value| Write {
        from: Some("2026-02-10T09:00:00Z"),
        ..price(at, value)
    };
    // The window opens 31 days after the product came on sale.
    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    s.write(waiting(JAN_20, 80)).await;
    assert_eq!(s.claim().await, claim(100, opens));

    s.write(waiting("2026-01-21T12:00:00Z", 90)).await;
    s.write(waiting("2026-01-22T12:00:00Z", 100)).await;
    assert_eq!(s.claim().await, None, "a write before the start computes it again");
    s.write(waiting("2026-01-23T12:00:00Z", 70)).await;
    assert_eq!(
        s.claim().await,
        claim(100, opens),
        "prices that never applied do not count"
    );

    s.write(Write {
        until: Some(MAR_20),
        ..waiting("2026-02-11T12:00:00Z", 70)
    })
    .await;
    assert_eq!(
        s.claim().await,
        claim(100, opens),
        "a new window after the start moves nothing"
    );

    // The window opens 31 days after the write, so no price applied in the 30 days before it.
    let s = Subject::created(&pool, price("2025-12-01T12:00:00Z", 100)).await;
    s.write(waiting(JAN_10, 80)).await;
    assert_eq!(s.claim().await, None);
}

#[tokio::test]
async fn a_price_whose_window_is_over_or_not_yet_reached_never_applied() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    s.write(Write {
        until: Some(JAN_10),
        ..price(JAN_15, 50)
    })
    .await;
    assert_eq!(s.claim().await, None, "a closed window sells at no price");
    s.write(price(JAN_20, 50)).await;
    assert_eq!(s.claim().await, claim(100, JAN_20));

    // 60 applied only until its window closed, before the 30 days began.
    let s = Subject::created(&pool, price("2025-12-01T12:00:00Z", 100)).await;
    s.write(Write {
        until: Some("2025-12-10T12:00:00Z"),
        ..price("2025-12-05T12:00:00Z", 60)
    })
    .await;
    s.write(price(JAN_15, 100)).await;
    s.write(price(JAN_20, 80)).await;
    assert_eq!(s.claim().await, claim(100, JAN_20));
}

#[tokio::test]
async fn a_returning_product_is_compared_with_the_30_days_before_its_return() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    for (back, want) in [(FEB_10, claim(100, FEB_10)), (MAR_20, None)] {
        let s = Subject::created(&pool, price(JAN_10, 100)).await;
        s.retire(JAN_20).await;
        s.write(price(back, 80)).await;
        assert_eq!(s.claim().await, want, "back on {back}");
        assert_eq!(
            chain(&pool, &s.id).await,
            [(100, true, true), (100, false, false), (80, true, false)]
        );
    }
    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    s.write(price(JAN_15, 80)).await;
    s.retire(JAN_20).await;
    s.write(price(FEB_10, 80)).await;
    assert_eq!(
        s.claim().await,
        claim(100, JAN_15),
        "the same price starts nothing on return"
    );
}

#[tokio::test]
async fn a_price_set_while_inactive_starts_when_the_product_goes_on_sale() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let off = |at, value| Write {
        active: false,
        ..price(at, value)
    };
    let s = Subject::created(&pool, off(JAN_10, 100)).await;
    s.write(price(JAN_15, 80)).await;
    assert_eq!(s.claim().await, None, "100 was never on sale");
    s.write(off(JAN_20, 60)).await;
    assert_eq!(s.claim().await, None);
    s.write(price(FEB_10, 60)).await;
    assert_eq!(s.claim().await, claim(80, FEB_10));
}

#[tokio::test]
async fn a_currency_change_leaves_no_claim_until_the_old_currency_is_out_of_the_period() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let eur = |at, value| Write {
        currency: "EUR",
        ..price(at, value)
    };
    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    s.write(price(JAN_15, 80)).await;
    s.write(eur(JAN_20, 25)).await;
    assert_eq!(
        s.claim().await,
        None,
        "the change removes the claim in the old currency"
    );
    s.write(eur(FEB_10, 20)).await;
    assert_eq!(s.claim().await, None, "PLN prices are in the 30 days");
    s.write(eur(MAR_20, 15)).await;
    assert_eq!(s.claim().await, claim(20, MAR_20));
}

#[tokio::test]
async fn a_zero_price_is_recorded_and_carries_no_claim() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    s.write(price(JAN_15, 0)).await;
    assert_eq!(s.claim().await, None);
    s.write(price(JAN_20, 80)).await;
    assert_eq!(s.claim().await, None, "0 is the lowest price of the period");
    assert_eq!(
        chain(&pool, &s.id).await,
        [(100, true, true), (0, true, false), (80, true, false)]
    );
}

#[tokio::test]
async fn a_clock_that_steps_back_leaves_periods_that_run_forward() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let s = Subject::created(&pool, price(JAN_20, 100)).await;
    s.write(price(JAN_10, 80)).await;
    s.write(price(JAN_20, 60)).await;
    let prices: Vec<i64> = chain(&pool, &s.id).await.into_iter().map(|r| r.0).collect();
    assert_eq!(prices, [100, 80, 60]);
}

#[tokio::test]
async fn every_product_of_a_feed_call_is_recorded_and_an_unchanged_call_writes_no_row() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("h");
    let mut grouped = decl("grouped", 100);
    grouped.group = Some(storeapi::ProductGroup {
        reference: "g".into(),
        name: "G".into(),
    });
    let call = vec![decl("plain", 100), grouped];
    svc.upsert_products(source.clone(), call.clone()).await.unwrap();
    svc.upsert_products(source.clone(), call.clone()).await.unwrap();
    let plain = id_of(&pool, &source, "plain").await;
    let grouped = id_of(&pool, &source, "grouped").await;
    for id in [&plain, &grouped] {
        assert_eq!(chain(&pool, id).await, [(100, true, true)]);
    }

    svc.retire(source.clone(), "plain".into()).await.unwrap();
    svc.retire(source.clone(), "plain".into()).await.unwrap();
    svc.upsert_products(source.clone(), call).await.unwrap();
    assert_eq!(
        chain(&pool, &plain).await,
        [(100, true, true), (100, false, false), (100, true, false)]
    );
    assert_eq!(rows(&pool, &grouped).await, 1);

    svc.upsert_products(source, vec![decl("plain", 80)]).await.unwrap();
    let lowest: i64 = sqlx::query_scalar(
        "SELECT lowest_price FROM store.price_claims WHERE product_id = $1 AND now() BETWEEN starts_at AND ends_at",
    )
    .bind(&plain)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(lowest, 100);

    let own = unique("own");
    svc.upsert_own_products(vec![decl(&own, 5)]).await.unwrap();
    svc.retire_own(own.clone()).await.unwrap();
    let id = id_of(&pool, storeapi::SOURCE_OWN, &own).await;
    assert_eq!(chain(&pool, &id).await, [(5, true, true), (5, false, false)]);
}

#[tokio::test]
async fn an_unchanged_write_keeps_the_claim_and_its_row() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let s = Subject::created(&pool, price(JAN_10, 100)).await;
    s.write(price(JAN_15, 80)).await;
    s.write(price(JAN_20, 80)).await;
    assert_eq!((s.rows().await, s.claim().await), (2, claim(100, JAN_15)));
}

#[tokio::test]
async fn calls_that_waited_for_the_same_product_leave_one_chain() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("h");
    svc.upsert_products(source.clone(), vec![decl("a", 100)]).await.unwrap();
    let id = id_of(&pool, &source, "a").await;

    let mut holder = pool.begin().await.unwrap();
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM store.products WHERE id = $1 FOR UPDATE")
        .bind(&id)
        .execute(&mut *holder)
        .await
        .unwrap();
    let calls: Vec<_> = [80, 60]
        .map(|p| {
            let (svc, source) = (svc.clone(), source.clone());
            tokio::spawn(async move { svc.upsert_products(source, vec![decl("a", p)]).await })
        })
        .into();
    // The second waiter queues behind the first, so it is blocked by it and not by the holder.
    let waiting = "SELECT count(*) FROM pg_stat_activity a WHERE a.pid <> $1 AND EXISTS ( \
                     SELECT 1 FROM unnest(pg_blocking_pids(a.pid)) AS b(pid) \
                      WHERE b.pid = $1 OR $1 = ANY (pg_blocking_pids(b.pid)))";
    for n in 0.. {
        let blocked: i64 = sqlx::query_scalar(waiting)
            .bind(holder_pid)
            .fetch_one(&pool)
            .await
            .unwrap();
        if blocked == 2 {
            break;
        }
        assert!(n < 500, "both calls should wait for the product, {blocked} do");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let released: String = sqlx::query_scalar("SELECT clock_timestamp()::text")
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    holder.commit().await.unwrap();
    for call in calls {
        call.await.unwrap().unwrap();
    }

    let periods = chain(&pool, &id).await;
    assert_eq!(periods.len(), 3, "{periods:?}");
    let offer: i64 = sqlx::query_scalar("SELECT price FROM store.offers WHERE product_id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(periods[2].0, offer);
    let after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM store.price_history WHERE product_id = $1 AND began_at > $2::text::timestamptz",
    )
    .bind(&id)
    .bind(released)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        after, 2,
        "a price applies from when its call got the product, not from when it began"
    );
}
