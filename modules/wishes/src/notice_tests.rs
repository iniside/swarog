use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::MAX_CART_LINES;
use testdb::test_pool;
use wishesapi::{Alert, AlertKind, Alerts};

use super::{Noticing, CALLS_PER_PASS, LEASE};
use crate::purge::plant_purged_user;
use crate::test_support::{alerts_over, drop_database, own_database, uuid, FakeStore};
use crate::Service;

const SHOP: &str = "https://shop.example/kovan/";
const PRICE: i64 = 1_000;
const USER: &str = "ann";

/// A shop with a database of its own: a pass takes every product and alert of its database.
struct Kit {
    shared: PgPool,
    database: String,
    pool: PgPool,
    store: Arc<FakeStore>,
    svc: Arc<Service>,
}

impl Kit {
    async fn new(shared: &PgPool) -> Kit {
        let (database, pool) = own_database(shared).await;
        let store = Arc::new(FakeStore::default());
        Kit {
            shared: shared.clone(),
            database,
            svc: alerts_over(&pool, store.clone(), Some(SHOP)).await,
            store,
            pool,
        }
    }

    async fn done(self) {
        drop(self.svc);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    async fn product(&self, available: i64) -> String {
        let product = uuid(&self.pool).await;
        self.store.sells(&product, PRICE, available);
        product
    }

    async fn ask(&self, user: &str, product: &str, kind: AlertKind, target: Option<i64>) -> Alert {
        let user = Identity::user(user.to_string());
        self.svc
            .ask_alert(user, product.into(), Some(kind), target)
            .await
            .unwrap()
    }

    async fn stock(&self, product: &str) -> Alert {
        self.ask(USER, product, AlertKind::Stock, None).await
    }

    async fn run(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(&self.pool).await.unwrap();
    }

    /// Makes everything stored `seconds` older.
    async fn later(&self, seconds: f64) {
        for sql in [
            "UPDATE wishes.alerts SET asked_at = asked_at - make_interval(secs => $1)",
            "UPDATE wishes.watched_products SET due_at = due_at - make_interval(secs => $1), \
                    claimed_at = claimed_at - make_interval(secs => $1), \
                    read_at = read_at - make_interval(secs => $1), \
                    buyable_since = buyable_since - make_interval(secs => $1)",
        ] {
            sqlx::query(sql).bind(seconds).execute(&self.pool).await.unwrap();
        }
    }

    /// The pass at which every product is due again.
    async fn next_pass(&self) -> usize {
        self.later(self.svc.noticing.every.as_secs_f64()).await;
        self.svc.notice().await.unwrap()
    }

    /// The alerts whose mail is to be sent, sorted.
    async fn noticed(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT alert_id FROM wishes.alert_mails ORDER BY alert_id")
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    /// Why each ended alert did.
    async fn ended(&self) -> Vec<(String, String)> {
        sqlx::query_as("SELECT id, ended_as FROM wishes.alerts WHERE ended_at IS NOT NULL ORDER BY id")
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
    }
}

fn sorted<const N: usize>(alerts: [&Alert; N]) -> Vec<String> {
    let mut ids = alerts.map(|a| a.id.clone()).to_vec();
    ids.sort();
    ids
}

const NOBODY: [String; 0] = [];

#[tokio::test]
async fn a_piece_that_comes_and_goes_is_not_back_and_one_that_stays_is_noticed_once() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(0).await;
    let alert = k.stock(&product).await;
    assert_eq!(k.svc.notice().await.unwrap(), 1);

    for _ in 0..2 {
        k.store.sells(&product, PRICE, 1);
        k.next_pass().await;
        k.store.sells(&product, PRICE, 0);
        k.next_pass().await;
    }
    k.store.sets(&product, PRICE, 1, false);
    k.next_pass().await;
    k.next_pass().await;
    assert_eq!(k.noticed().await, NOBODY);

    k.store.sells(&product, PRICE, 1);
    k.next_pass().await;
    assert_eq!(k.svc.notice().await.unwrap(), 0, "it is not due again so soon");
    assert_eq!(k.noticed().await, NOBODY);
    k.next_pass().await;
    assert_eq!(k.noticed().await, sorted([&alert]));

    assert_eq!(k.next_pass().await, 0, "nobody waits for it any more");
    assert_eq!(k.noticed().await, sorted([&alert]));
    assert_eq!(k.ended().await, [], "the alert ends with its mail");
    k.done().await;
}

/// The new alert proves that the product was gone between two reads that both could sell it.
#[tokio::test]
async fn a_product_gone_between_two_reads_starts_over_when_somebody_asked_meanwhile() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(0).await;
    let first = k.stock(&product).await;
    k.store.sells(&product, PRICE, 1);
    k.next_pass().await;
    k.store.sells(&product, PRICE, 0);
    let second = k.ask("bob", &product, AlertKind::Stock, None).await;
    k.store.sells(&product, PRICE, 1);
    k.next_pass().await;
    assert_eq!(k.noticed().await, NOBODY);
    k.next_pass().await;
    assert_eq!(k.noticed().await, sorted([&first, &second]));
    k.done().await;
}

#[tokio::test]
async fn an_alert_of_a_product_that_was_back_before_is_noticed_too() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(5).await;
    k.ask("bob", &product, AlertKind::Price, Some(1)).await;
    k.svc.notice().await.unwrap();
    k.next_pass().await;
    k.store.sells(&product, PRICE, 0);
    let alert = k.stock(&product).await;
    k.store.sells(&product, PRICE, 5);
    k.next_pass().await;
    assert_eq!(k.noticed().await, NOBODY);
    k.next_pass().await;
    assert_eq!(k.noticed().await, sorted([&alert]));
    k.done().await;
}

#[tokio::test]
async fn a_store_that_is_away_or_does_not_know_the_product_changes_nothing() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(0).await;
    let stock = k.stock(&product).await;
    let price = k.ask(USER, &product, AlertKind::Price, None).await;
    k.store.sells(&product, PRICE - 1, 1);
    k.svc.notice().await.unwrap();
    let known = "SELECT count(*) FROM wishes.watched_products \
                  WHERE read_at IS NOT NULL AND buyable_since = read_at AND lease IS NULL AND due_at > now()";
    assert_eq!(k.count(known).await, 1);

    for down in [Status::Unavailable, Status::NotFound, Status::Internal] {
        *k.store.fails.lock().unwrap() = Some(down);
        k.later(300.0).await;
        assert_eq!(k.svc.notice().await.unwrap_err().status, down);
        assert_eq!(k.count(known).await, 1);
    }
    *k.store.fails.lock().unwrap() = None;
    let check = k.store.checks.lock().unwrap().remove(&product).unwrap();
    k.next_pass().await;
    assert_eq!(k.count(known).await, 1);
    assert_eq!((k.noticed().await, k.ended().await), (vec![], vec![]));

    k.store.checks.lock().unwrap().insert(product, check);
    k.next_pass().await;
    assert_eq!(k.noticed().await, sorted([&stock, &price]));
    k.done().await;
}

#[tokio::test]
async fn a_price_alert_is_met_below_the_price_at_asking_or_at_its_target_while_the_product_can_be_bought() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(3).await;
    let any = k.ask(USER, &product, AlertKind::Price, None).await;
    let target = k.ask("bob", &product, AlertKind::Price, Some(900)).await;
    k.svc.notice().await.unwrap();
    for (price, available) in [(PRICE, 3), (PRICE + 1, 3), (800, 0)] {
        k.store.sells(&product, price, available);
        k.next_pass().await;
        k.next_pass().await;
        assert_eq!(k.noticed().await, NOBODY, "{price} {available}");
    }

    k.store.sells(&product, 901, 3);
    k.next_pass().await;
    k.next_pass().await;
    assert_eq!(k.noticed().await, sorted([&any]));
    k.store.sells(&product, 900, 3);
    k.next_pass().await;
    assert_eq!(k.noticed().await, sorted([&any, &target]));
    k.done().await;
}

#[tokio::test]
async fn a_price_alert_ends_when_the_currency_changes_and_can_be_asked_for_again() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(0).await;
    let price = k.ask(USER, &product, AlertKind::Price, None).await;
    let stock = k.stock(&product).await;
    let met = k.product(1).await;
    let noticed = k.ask(USER, &met, AlertKind::Price, None).await;
    k.ask("bob", &met, AlertKind::Price, Some(1)).await;
    k.store.sells(&met, 900, 1);
    k.svc.notice().await.unwrap();
    k.next_pass().await;
    assert_eq!(k.noticed().await, sorted([&noticed]));

    for id in [&product, &met] {
        let mut checks = k.store.checks.lock().unwrap();
        let check = checks.get_mut(id).unwrap();
        (check.price, check.currency) = (10, "EUR".into());
    }
    k.next_pass().await;
    assert_eq!(k.noticed().await, NOBODY);
    let ended = k.ended().await;
    assert_eq!(ended.len(), 3);
    assert!(ended.iter().all(|(id, why)| why == "currency" && *id != stock.id));
    let again = k.ask(USER, &product, AlertKind::Price, None).await;
    assert_ne!(again.id, price.id);
    assert_eq!(again.currency.as_deref(), Some("EUR"));
    k.done().await;
}

#[tokio::test]
async fn an_alert_past_its_time_ends_with_its_mail_also_in_a_shop_without_an_address() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let (old, new) = (k.product(0).await, k.product(0).await);
    let expired = k.stock(&old).await;
    k.later(86_400.0).await;
    k.stock(&new).await;
    k.run("INSERT INTO wishes.alert_mails (alert_id) SELECT id FROM wishes.alerts")
        .await;

    let mut off = Service::new(k.pool.clone(), None);
    off.noticing.days = 2;
    assert_eq!(off.notice().await.unwrap(), 0);
    assert_eq!(k.ended().await, []);
    off.noticing.days = 1;
    assert_eq!(off.notice().await.unwrap(), 0);
    assert_eq!(k.ended().await, [(expired.id, "expired".to_string())]);
    assert_eq!(k.noticed().await.len(), 1);
    assert_eq!(k.count("SELECT count(*) FROM wishes.watched_products").await, 0);
    k.done().await;
}

/// Opens an alert of a user of its own for each of `n` new products that cannot be bought.
async fn crowd(k: &Kit, n: usize) {
    let products: Vec<String> = sqlx::query_scalar(
        "INSERT INTO wishes.alerts (user_id, product_id, kind) \
         SELECT 'u' || i, gen_random_uuid()::text, 'stock' FROM generate_series(1, $1) i RETURNING product_id",
    )
    .bind(n as i64)
    .fetch_all(&k.pool)
    .await
    .unwrap();
    for product in products {
        k.store.sells(&product, PRICE, 0);
    }
}

#[tokio::test]
async fn a_pass_makes_a_bounded_number_of_calls_and_the_next_one_goes_on_with_the_longest_unread() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let full = CALLS_PER_PASS * MAX_CART_LINES;
    crowd(&k, full + 30).await;
    k.ask("bob", &k.product(1).await, AlertKind::Price, None).await;
    k.store.checked.lock().unwrap().clear();
    assert_eq!(k.svc.notice().await.unwrap(), full);
    assert_eq!(k.store.checked.lock().unwrap().len(), CALLS_PER_PASS);
    assert_eq!(k.next_pass().await, full);
    let calls = std::mem::take(&mut *k.store.checked.lock().unwrap());
    let first: HashSet<&String> = calls[..CALLS_PER_PASS].iter().flatten().collect();
    assert_eq!(first.len(), full);
    let unread = calls[CALLS_PER_PASS].iter().filter(|id| !first.contains(id));
    assert_eq!(unread.count(), 31);
    k.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_workers_at_once_ask_about_each_product_once_and_notice_each_alert_once() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    crowd(&k, 170).await;
    let other = {
        let svc = Service::new(k.pool.clone(), k.svc.shop.clone());
        let _ = svc.storefront.set(k.store.clone());
        svc
    };
    for check in k.store.checks.lock().unwrap().values_mut() {
        check.available = 1;
    }
    for pass in 1..=2 {
        let (a, b) = tokio::join!(k.svc.notice(), other.notice());
        assert_eq!(a.unwrap() + b.unwrap(), 170, "pass {pass}");
        k.later(300.0).await;
    }
    assert_eq!(k.noticed().await.len(), 170);
    k.done().await;
}

/// Ten products share their first call with one that fails every call it is in.
#[tokio::test]
async fn a_product_that_always_fails_does_not_keep_the_others_from_being_read() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    crowd(&k, 11).await;
    let poison = k.store.checks.lock().unwrap().keys().next().cloned();
    *k.store.poison.lock().unwrap() = poison;
    assert_eq!(k.svc.notice().await.unwrap_err().status, Status::Internal);
    let read = "SELECT count(*) FROM wishes.watched_products WHERE read_at IS NOT NULL";
    assert_eq!(k.count(read).await, 0);
    for _ in 0..200 {
        k.later(5.0).await;
        let _ = k.svc.notice().await;
    }
    assert_eq!(k.count(read).await, 10);
    k.done().await;
}

#[tokio::test]
async fn an_alert_stopped_asked_again_or_purged_between_the_read_and_the_write_is_not_noticed() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(1).await;
    for user in ["stops", "asks-again", "deleted", "stays"] {
        k.ask(user, &product, AlertKind::Price, None).await;
    }
    k.svc.notice().await.unwrap();
    k.later(300.0).await;
    k.store.sells(&product, 800, 1);
    let claim = k.svc.claim_products().await.unwrap().unwrap();

    let alerts = |user: &str| k.svc.my_alerts(Identity::user(user.to_string()));
    let stopped = alerts("stops").await.unwrap().items.remove(0);
    let me = Identity::user("stops".to_string());
    k.svc.stop_alert(me, stopped.id).await.unwrap();
    k.store.sells(&product, 1_200, 1);
    k.ask("asks-again", &product, AlertKind::Price, Some(1_100)).await;
    k.store.sells(&product, 800, 1);
    let mut tx = k.pool.begin().await.unwrap();
    plant_purged_user(&mut tx, "deleted").await.unwrap();
    tx.commit().await.unwrap();

    k.svc.read_claimed(claim).await.unwrap();
    let stays = alerts("stays").await.unwrap().items.remove(0);
    assert_eq!(k.noticed().await, sorted([&stays]));
    k.next_pass().await;
    let again = alerts("asks-again").await.unwrap().items.remove(0);
    assert_eq!(k.noticed().await, sorted([&stays, &again]));
    k.done().await;
}

#[tokio::test]
async fn an_alert_another_writer_holds_is_left_to_the_next_read() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(0).await;
    let alert = k.stock(&product).await;
    k.store.sells(&product, PRICE, 1);
    k.svc.notice().await.unwrap();

    let mut writer = k.pool.begin().await.unwrap();
    k.later(300.0).await;
    sqlx::query("SELECT 1 FROM wishes.alerts WHERE id = $1 FOR UPDATE")
        .bind(&alert.id)
        .execute(&mut *writer)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), k.svc.notice())
        .await
        .expect("a pass waits for no writer")
        .unwrap();
    assert_eq!(k.noticed().await, NOBODY);
    writer.rollback().await.unwrap();
    k.next_pass().await;
    assert_eq!(k.noticed().await, sorted([&alert]));
    k.done().await;
}

#[tokio::test]
async fn a_lapsed_lease_is_taken_over_and_the_answer_of_the_late_worker_is_dropped() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = k.product(0).await;
    k.stock(&product).await;
    k.run("SELECT wishes.watch_products()").await;
    let late = k.svc.claim_products().await.unwrap().unwrap();
    assert!(k.svc.claim_products().await.unwrap().is_none());
    k.later(LEASE.as_secs_f64()).await;
    let taker = k.svc.claim_products().await.unwrap().unwrap();
    assert_eq!(taker.products, late.products);

    k.store.sells(&product, PRICE, 1);
    k.svc.read_claimed(late).await.unwrap();
    let read = "SELECT count(*) FROM wishes.watched_products WHERE read_at IS NOT NULL";
    assert_eq!(k.count(read).await, 0);
    k.svc.read_claimed(taker).await.unwrap();
    assert_eq!(k.count(read).await, 1);
    k.done().await;
}

#[test]
fn the_settings_are_whole_numbers_in_their_range() {
    let of = |seconds: u64, days: u32| Noticing {
        every: Duration::from_secs(seconds),
        days,
    };
    assert_eq!(Noticing::parse("", " ").unwrap(), of(300, 365));
    assert_eq!(Noticing::parse(" 1 ", "3650").unwrap(), of(1, 3650));
    assert_eq!(Noticing::parse("86400", "1").unwrap(), of(86_400, 1));
    for bad in ["0", "-1", "86401", "2.5", "often"] {
        let e = Noticing::parse(bad, "").unwrap_err().to_string();
        assert!(e.contains("WISHES_ALERT_READ_SECONDS"), "{bad}: {e}");
        let e = Noticing::parse("", bad).unwrap_err().to_string();
        assert!(e.contains("WISHES_ALERT_DAYS"), "{bad}: {e}");
    }
}
