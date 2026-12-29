use bus::AnyTx;
use paymentsapi::{PayoutLine, PayoutLineKind as Kind, PayoutState};
use storeapi::Order;

use super::*;
use crate::order_tests::payment;
use crate::payouts::tests::{charged, line, Desk, TOTAL};
use crate::PaidOutcome;

/// Order, provider that has the money; NULL while it is being asked for.
type Missing = Vec<(String, Option<String>)>;

fn no_orders() -> Missing {
    vec![]
}

fn at(orders: &[(&Order, &str)]) -> Missing {
    let mut all: Missing = orders.iter().map(|(o, p)| (o.id.clone(), Some((*p).into()))).collect();
    all.sort();
    all
}

fn of(o: &Order, paid: &str) -> PayoutLine {
    line(&format!("l-{}", o.id), Kind::Payment, TOTAL, paid)
}

fn of_charge(o: &Order) -> PayoutLine {
    charged(of(o, "ch"), "store", &o.id)
}

impl Desk {
    async fn fires(&self, name: &str) {
        let mut tx = self.w.k.pool.begin().await.unwrap();
        let delivery = Delivery {
            event_id: "store:test",
            tx: AnyTx::new(&mut *tx),
        };
        let payload = serde_json::to_vec(&serde_json::json!({ "name": name })).unwrap();
        PayoutCheck.call(delivery, payload).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The schedule fires and the worker runs.
    async fn day(&self) {
        self.fires("store-payouts").await;
        self.w.svc().payouts_pass(50).await.unwrap();
    }

    /// Paid `days` ago.
    async fn aged(&self, o: &Order, days: i32) {
        sqlx::query("UPDATE store.orders SET paid_at = now() - make_interval(days => $2) WHERE id = $1")
            .bind(&o.id)
            .bind(days)
            .execute(&self.w.k.pool)
            .await
            .unwrap();
    }

    async fn paid_ago(&self, days: i32) -> (Order, String) {
        let (o, paid) = self.paid().await;
        self.aged(&o, days).await;
        (o, paid)
    }

    /// Paid by a charge at `provider`.
    async fn charged_ago(&self, days: i32, provider: &str) -> Order {
        let o = self.w.paid().await;
        self.w.bank.put(&o.id, |c| c.provider = provider.into());
        self.aged(&o, days).await;
        o
    }

    /// The store hears of a payout of `provider` that arrived `days` ago.
    async fn arrives(&self, id: &str, provider: &str, days: i32, lines: Vec<PayoutLine>) {
        let day: String = sqlx::query_scalar("SELECT to_char(now() - make_interval(days => $1), 'YYYY-MM-DD')")
            .bind(days)
            .fetch_one(&self.w.k.pool)
            .await
            .unwrap();
        self.till.pays(id, lines);
        self.till
            .put(id, |p| (p.provider, p.arrives_on) = (provider.into(), day));
        self.told(id).await;
    }

    async fn fails(&self, id: &str) {
        self.till.put(id, |p| p.state = PayoutState::Failed);
        self.told(id).await;
    }

    async fn missing(&self) -> Missing {
        sqlx::query_as("SELECT order_id, provider FROM store.payout_missing ORDER BY order_id COLLATE \"C\"")
            .fetch_all(&self.w.k.pool)
            .await
            .unwrap()
    }

    async fn difference(&self, line: &str) -> (Option<String>, Option<String>) {
        sqlx::query_as("SELECT order_id, difference FROM store.payout_lines WHERE line_ref = $1")
            .bind(line)
            .fetch_one(&self.w.k.pool)
            .await
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_webhook_puts_a_line_beside_its_order_the_next_day() {
    let Some(d) = Desk::new().await else { return };
    let (late, old) = (d.w.open().await, d.w.open().await);
    let (late_paid, old_paid) = (payment(&late), payment(&old));
    let (known, known_ref) = d.paid().await;
    let mut lines = vec![
        line("late", Kind::Payment, TOTAL, &late_paid.payment_ref),
        line("old", Kind::Payment, TOTAL, &old_paid.payment_ref),
        line("known", Kind::Payment, TOTAL, &known_ref),
    ];
    lines.extend((0..4).map(|n| line(&format!("nobody {n}"), Kind::Payment, 5, "nobody")));
    d.arrives("p", "fake", 1, lines).await;
    d.run("UPDATE store.payout_lines SET created_at = now() - interval '61 days' WHERE line_ref = 'old'")
        .await;
    for fact in [late_paid, old_paid] {
        assert_eq!(d.w.svc().mark_paid(fact).await.unwrap(), PaidOutcome::Paid);
    }
    let no_order = (None, Some("no_order".to_owned()));
    let stamp = "SELECT checked_at::text FROM store.payout_lines WHERE line_ref = 'known'";
    let before: String = sqlx::query_scalar(stamp).fetch_one(&d.w.k.pool).await.unwrap();

    d.fires("store-reconcile").await;
    d.w.svc().payouts_pass(50).await.unwrap();
    assert_eq!(
        d.difference("late").await,
        no_order,
        "another schedule asks for nothing"
    );

    // Pages of two: the line is found on whichever page it is, and the walk ends.
    d.fires("store-payouts").await;
    d.w.svc().walk_payouts(50, 2).await.unwrap();
    assert_eq!(d.difference("late").await, (Some(late.id.clone()), None));
    assert_eq!(
        d.difference("old").await,
        no_order,
        "only the last 60 days are looked at"
    );
    assert_eq!(d.difference("nobody 3").await, no_order);
    assert_eq!(d.difference("known").await, (Some(known.id.clone()), None));
    let after: String = sqlx::query_scalar(stamp).fetch_one(&d.w.k.pool).await.unwrap();
    assert_eq!(after, before, "a matched line is not touched");

    // The next day it starts from the first line again.
    d.run("UPDATE store.payout_lines SET order_id = NULL, difference = 'no_order' WHERE line_ref = 'late'")
        .await;
    d.day().await;
    assert_eq!(d.difference("late").await, (Some(late.id.clone()), None));
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paid_order_in_no_payout_is_missing_until_its_line_comes() {
    let Some(d) = Desk::new().await else { return };
    let (carried, carried_ref) = d.paid_ago(20).await;
    let (lost, lost_ref) = d.paid_ago(20).await;
    let (returned, returned_ref) = d.paid_ago(20).await;
    let (before, _) = d.paid_ago(40).await;
    let (young, _) = d.paid_ago(13).await;
    // Paid at providers that never had a payout.
    let (card, _) = d.paid_ago(20).await;
    sqlx::query("UPDATE store.orders SET paid_provider = 'giftcards' WHERE id = $1")
        .bind(&card.id)
        .execute(&d.w.k.pool)
        .await
        .unwrap();
    d.day().await;
    assert_eq!(d.missing().await, no_orders(), "no payout of any provider is known yet");

    let refund = line("refund", Kind::Refund, TOTAL, &returned_ref);
    d.arrives("p", "fake", 30, vec![of(&carried, &carried_ref), refund])
        .await;
    d.day().await;
    let both = at(&[(&lost, "fake"), (&returned, "fake")]);
    assert_eq!(d.missing().await, both, "a refund alone brings no payment");

    d.arrives("late", "fake", 1, vec![of(&lost, &lost_ref)]).await;
    assert_eq!(d.missing().await, at(&[(&returned, "fake")]));
    d.day().await;
    assert_eq!(d.missing().await, at(&[(&returned, "fake")]));

    d.aged(&young, 15).await;
    d.day().await;
    let found = at(&[(&returned, "fake"), (&young, "fake")]);
    assert_eq!(d.missing().await, found);

    // An earlier payout that is heard of late moves the start back.
    d.arrives("earlier", "fake", 45, vec![]).await;
    d.day().await;
    let found = at(&[(&returned, "fake"), (&young, "fake"), (&before, "fake")]);
    assert_eq!(d.missing().await, found);
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payout_that_fails_leaves_its_orders_missing_before_and_after_the_walk() {
    let Some(d) = Desk::new().await else { return };
    // Older than the first payout, so no walk ever comes to it.
    let (first, first_ref) = d.paid_ago(35).await;
    let (walked, walked_ref) = d.paid_ago(20).await;
    let (twice, twice_ref) = d.paid_ago(20).await;
    let (young, young_ref) = d.paid_ago(5).await;
    let lines = vec![
        of(&first, &first_ref),
        of(&walked, &walked_ref),
        of(&twice, &twice_ref),
        of(&young, &young_ref),
    ];
    d.arrives("p", "fake", 30, lines.clone()).await;
    d.arrives("other", "fake", 10, vec![of(&twice, &twice_ref)]).await;
    d.day().await;
    assert_eq!(d.missing().await, no_orders());

    // After the walk; the young order is still before it.
    d.fails("p").await;
    let failed = at(&[(&first, "fake"), (&walked, "fake")]);
    assert_eq!(d.missing().await, failed);
    d.fails("p").await;
    d.day().await;
    assert_eq!(d.missing().await, failed);
    d.aged(&young, 15).await;
    d.day().await;
    let failed = at(&[(&first, "fake"), (&walked, "fake"), (&young, "fake")]);
    assert_eq!(d.missing().await, failed);

    // A later payout carries them after all.
    d.arrives("again", "fake", 1, lines).await;
    assert_eq!(d.missing().await, no_orders());

    // It failed before its lines were copied: the last page finds what is missing.
    let (gone, gone_ref) = d.paid_ago(18).await;
    let mut lines: Vec<PayoutLine> = (0..3)
        .map(|n| line(&format!("n{n}"), Kind::Payment, 5, "nobody"))
        .collect();
    lines.insert(0, of(&gone, &gone_ref));
    d.till.pays("copied late", lines);
    d.till.put("copied late", |p| p.state = PayoutState::Failed);
    d.told("copied late").await;
    assert_eq!(d.missing().await, at(&[(&gone, "fake")]));
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_provider_of_the_charge_decides_whether_its_order_is_missing() {
    let Some(d) = Desk::new().await else { return };
    let (plain, _) = d.paid_ago(20).await;
    let at_fake = d.charged_ago(20, "fake").await;
    let at_stripe = d.charged_ago(20, "stripe").await;
    let later_stripe = d.charged_ago(15, "stripe").await;
    let carried = d.charged_ago(15, "stripe").await;
    let nowhere = d.charged_ago(20, "other").await;
    d.arrives("f", "fake", 30, vec![]).await;
    d.arrives("s", "stripe", 17, vec![of_charge(&carried)]).await;

    // While payments is away nothing is said of the charges, and the rest goes on.
    d.w.bank.set_away(true);
    d.day().await;
    let told: Missing = d.missing().await.into_iter().filter(|(_, p)| p.is_some()).collect();
    assert_eq!(told, at(&[(&plain, "fake")]));
    let asked = "SELECT count(*) FILTER (WHERE last_error IS NOT NULL), count(*) FROM store.payout_missing WHERE provider IS NULL";
    let (failed, waiting): (i64, i64) = sqlx::query_as(asked).fetch_one(&d.w.k.pool).await.unwrap();
    assert_eq!(
        (failed, waiting),
        (1, 4),
        "one question without an answer ends the pass"
    );

    d.w.bank.set_away(false);
    d.run("UPDATE store.payout_missing SET next_attempt_at = now() WHERE provider IS NULL")
        .await;
    d.w.svc().payouts_pass(50).await.unwrap();
    let found = at(&[(&plain, "fake"), (&at_fake, "fake"), (&later_stripe, "stripe")]);
    assert_eq!(d.missing().await, found, "{} {}", at_stripe.id, nowhere.id);

    d.arrives("s2", "stripe", 1, vec![of_charge(&later_stripe)]).await;
    d.fails("s").await;
    let found = at(&[(&plain, "fake"), (&at_fake, "fake"), (&carried, "stripe")]);
    assert_eq!(d.missing().await, found);

    // Paid before the first payout of its provider, which had its payment and failed before the walk.
    let failed = d.charged_ago(10, "third").await;
    d.arrives("t", "third", 5, vec![of_charge(&failed)]).await;
    d.fails("t").await;
    assert_eq!(d.missing().await, found);
    d.aged(&failed, 14).await;
    d.day().await;
    let found = at(&[
        (&plain, "fake"),
        (&at_fake, "fake"),
        (&carried, "stripe"),
        (&failed, "third"),
    ]);
    assert_eq!(d.missing().await, found);

    // Its payment is in a payout by the time payments answers.
    let quick = d.charged_ago(14, "fake").await;
    d.fires("store-payouts").await;
    d.w.svc().walk_payouts(50, WALK_PAGE).await.unwrap();
    assert!(d.missing().await.contains(&(quick.id.clone(), None)));
    d.arrives("f2", "fake", 1, vec![of_charge(&quick)]).await;
    d.w.svc().payouts_pass(50).await.unwrap();
    assert_eq!(d.missing().await, found);
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_walk_goes_on_where_it_stopped_and_agrees_with_a_payout_beside_it() {
    let Some(d) = Desk::new().await else { return };
    let mut orders = vec![];
    for days in [20, 19, 18, 17, 16] {
        orders.push(d.paid_ago(days).await);
    }
    // Two paid at the same moment, on two sides of a page.
    d.run("UPDATE store.orders SET paid_at = (SELECT min(o.paid_at) FROM store.orders o) WHERE paid_at < now() - interval '18 days 12 hours'")
        .await;
    d.arrives("p", "fake", 30, vec![]).await;
    d.fires("store-payouts").await;
    d.w.svc().walk_payouts(2, 1).await.unwrap();
    assert_eq!(d.missing().await.len(), 1, "the lines and one order");

    // The process ends in the middle of a page.
    let mut tx = d.w.k.pool.begin().await.unwrap();
    sqlx::query("SELECT store.walk_payouts(1)")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(d.missing().await.len(), 1);
    d.w.svc().walk_payouts(1, 1).await.unwrap();
    assert_eq!(d.missing().await.len(), 2);

    // The page with the third order is not committed yet while the payout with this order is recorded.
    let mut tx = d.w.k.pool.begin().await.unwrap();
    sqlx::query("SELECT store.walk_payouts(1)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let (third, third_ref) = &orders[2];
    let recorded = d.arrives("q", "fake", 1, vec![of(third, third_ref)]);
    let committed = async {
        let waits = "SELECT count(*) FROM pg_locks WHERE NOT granted AND locktype = 'advisory' \
                        AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";
        while sqlx::query_scalar::<_, i64>(waits)
            .fetch_one(&d.w.k.pool)
            .await
            .unwrap()
            == 0
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tx.commit().await.unwrap();
    };
    let both = async { tokio::join!(recorded, committed) };
    tokio::time::timeout(std::time::Duration::from_secs(20), both)
        .await
        .expect("the payout waits for the walk");
    d.w.svc().payouts_pass(50).await.unwrap();
    let left = [0, 1, 3, 4].map(|n| (&orders[n].0, "fake"));
    assert_eq!(d.missing().await, at(&left));
    let due = "SELECT count(*) FROM store.payout_walks WHERE due_at IS NOT NULL OR finished_at IS NULL";
    let due: i64 = sqlx::query_scalar(due).fetch_one(&d.w.k.pool).await.unwrap();
    assert_eq!(due, 0);
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_walk_reads_its_orders_by_an_index() {
    let Some(d) = Desk::new().await else { return };
    for sql in [
        "INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at, paid_provider, \
                payment_ref, paid_at) \
         SELECT 'plan-' || n, 'u', 'k' || n, 's', 'paid', 'PLN', 1, now(), 'fake', 'r' || n, now() - make_interval(mins => n) \
           FROM generate_series(1, 20000) n",
        "ANALYZE store.orders",
    ] {
        d.run(sql).await;
    }
    let sql = WALKED_ORDERS
        .replace("v_walk.provider", "$1")
        .replace("v_walk.at_time", "$2::timestamptz")
        .replace("v_walk.at_id", "$3")
        .replace("p_limit", "$4");
    let mut tx = d.w.k.pool.begin().await.unwrap();
    // A generic plan is what a function comes to keep.
    sqlx::query("SET LOCAL plan_cache_mode = force_generic_plan")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {sql}")))
        .bind("fake")
        .bind("2026-01-01")
        .bind("")
        .bind(200i32)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let plan = plan.join("\n");
    assert!(plan.contains("orders_paid_walk_idx"), "{plan}");
    assert!(!plan.contains("Sort"), "{plan}");
    assert!(!plan.contains("Seq Scan"), "{plan}");
    d.w.k.close().await;
}
