use std::sync::Arc;

use mailevents::SendRequested;
use opsapi::{Identity, Status};
use sqlx::PgPool;
use testdb::test_pool;
use wishesapi::{Alert, AlertKind, Alerts};

use super::{Claimed, Outcome, Sending, LEASE, MAILS_PER_PASS};
use crate::purge::{plant_purged_user, sweep_purged_users};
use crate::test_support::{alerts_over, drop_database, own_database, uuid, Away, FakeContacts, FakeStore};
use crate::Service;

const SHOP: &str = "https://shop.example/kovan/";
const PRICE: i64 = 1_000;

/// A shop with a database of its own: a pass takes every met alert of its database.
struct Kit {
    shared: PgPool,
    database: String,
    pool: PgPool,
    store: Arc<FakeStore>,
    contacts: Arc<FakeContacts>,
    svc: Arc<Service>,
}

impl Kit {
    async fn new(shared: &PgPool) -> Kit {
        let (database, pool) = own_database(shared).await;
        let store = Arc::new(FakeStore::default());
        alerts_over(&pool, store.clone(), Some(SHOP)).await;
        let contacts = Arc::new(FakeContacts::default());
        Kit {
            shared: shared.clone(),
            database,
            svc: process(&pool, &store, &contacts, Sending::default()),
            store,
            contacts,
            pool,
        }
    }

    /// Another process of the same shop.
    fn process(&self, sending: Sending) -> Arc<Service> {
        process(&self.pool, &self.store, &self.contacts, sending)
    }

    async fn done(self) {
        drop(self.svc);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    /// The alert of a user with a verified address for a new product, which is back since.
    async fn met(&self, user: &str) -> Alert {
        self.contacts.sets(user, true, "en");
        let product = uuid(&self.pool).await;
        self.store.sells(&product, PRICE, 0);
        let alert = self.ask(user, &product, AlertKind::Stock, None).await;
        self.store.sells(&product, PRICE, 1);
        self.notice_all().await;
        alert
    }

    /// The store's page of the product names it in English.
    fn names_in_english(&self, product: &str, name: &str) {
        let view = serde_json::json!({
            "id": product, "source": "own", "name": "A product", "names": {"en": name},
            "variants": [{"product": {
                "product": {"id": product, "source": "own", "external_ref": "r", "kind": "physical",
                            "title": "A product", "description": ""},
                "offer": {"price": PRICE, "price_source": "fiat", "currency": "PLN", "active": true},
                "stock": {"available": 1}
            }}]
        });
        let view = serde_json::from_value(view).unwrap();
        self.store.views.lock().unwrap().insert(product.into(), view);
    }

    async fn ask(&self, user: &str, product: &str, kind: AlertKind, target: Option<i64>) -> Alert {
        self.svc
            .ask_alert(me(user), product.into(), Some(kind), target)
            .await
            .unwrap()
    }

    /// Every open alert is met, as a pass that notices them together leaves it.
    async fn notice_all(&self) {
        self.run(
            "INSERT INTO wishes.alert_mails (alert_id) SELECT id FROM wishes.alerts WHERE ended_at IS NULL \
             ON CONFLICT (alert_id) DO NOTHING",
        )
        .await;
    }

    async fn run(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(&self.pool).await.unwrap();
    }

    async fn claim(&self) -> Claimed {
        self.svc.claim_mail().await.unwrap().expect("a mail is due")
    }

    async fn send(&self, job: &Claimed) -> Outcome {
        self.svc.run_mail(self.svc.shop.as_ref().unwrap(), job).await.unwrap()
    }

    /// Makes what is stored of the mails `seconds` older.
    async fn later(&self, seconds: f64) {
        for sql in [
            "UPDATE wishes.alert_mails SET next_attempt_at = next_attempt_at - make_interval(secs => $1)",
            "UPDATE wishes.mail_quota SET window_started_at = window_started_at - make_interval(secs => $1)",
        ] {
            sqlx::query(sql).bind(seconds).execute(&self.pool).await.unwrap();
        }
    }

    async fn mails(&self) -> Vec<SendRequested> {
        let rows: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' \
              ORDER BY producer_xid, tie_breaker",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap();
        rows.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect()
    }

    /// The users mailed, in order.
    async fn mailed(&self) -> Vec<String> {
        let mails = self.mails().await.into_iter();
        mails.map(|m| m.to.replace("@mail.example", "")).collect()
    }

    /// Attempts, the reason and the seconds until the next try.
    async fn waits(&self, alert: &Alert) -> (i32, Option<String>, f64) {
        sqlx::query_as(
            "SELECT attempts, last_error, extract(epoch FROM next_attempt_at - now())::float8 \
               FROM wishes.alert_mails WHERE alert_id = $1",
        )
        .bind(&alert.id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
    }

    async fn open(&self, user: &str) -> usize {
        self.svc.my_alerts(me(user)).await.unwrap().items.len()
    }

    async fn delete_user(&self, user: &str) {
        let mut tx = self.pool.begin().await.unwrap();
        plant_purged_user(&mut tx, user).await.unwrap();
        tx.commit().await.unwrap();
    }
}

fn process(pool: &PgPool, store: &Arc<FakeStore>, contacts: &Arc<FakeContacts>, sending: Sending) -> Arc<Service> {
    let mut svc = Service::new(pool.clone(), Some(SHOP.parse().unwrap()));
    svc.sending = sending;
    let _ = svc.storefront.set(store.clone());
    let _ = svc.contacts.set(contacts.clone());
    let transport = asyncevents::testing::transport(pool.clone());
    let _ = svc.bus.set(Arc::new(bus::Bus::with_transport(transport.handle())));
    Arc::new(svc)
}

fn me(user: &str) -> Identity {
    Identity::user(user.to_string())
}

fn limit(per_hour: u32) -> Sending {
    Sending { on: true, per_hour }
}

fn token_in(mail: &SendRequested) -> String {
    let (_, rest) = mail
        .body
        .split_once("https://shop.example/kovan/#/stop-alerts?token=")
        .unwrap();
    rest.lines().next().unwrap().to_string()
}

const WAITING: &str = "SELECT count(*) FROM wishes.alert_mails";

#[tokio::test]
async fn a_mail_names_the_product_by_the_shops_name_and_goes_by_title_when_the_store_does_not_give_it() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    for (user, away, subject) in [
        ("ann", None, "Available again: An English name"),
        (
            "bob",
            Some(Away::Refuses(Status::Unavailable)),
            "Available again: A product",
        ),
        ("cyd", Some(Away::Silent), "Available again: A product"),
    ] {
        let alert = k.met(user).await;
        k.names_in_english(&alert.product_id, "An English name");
        *k.store.view_away.lock().unwrap() = away;
        assert_eq!(k.svc.send_mails().await.unwrap(), 1, "{user}");
        assert_eq!(k.mails().await.last().unwrap().subject, subject, "{user}");
    }
    assert_eq!(k.count(WAITING).await, 0);
    k.done().await;
}

#[tokio::test]
async fn a_met_alert_is_mailed_once_in_the_users_language_and_its_link_stops_the_others() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let alert = k.met("ann").await;
    k.contacts.sets("ann", true, "pl");
    assert_eq!(k.svc.send_mails().await.unwrap(), 1);
    assert_eq!(k.svc.send_mails().await.unwrap(), 0);

    let mails = k.mails().await;
    let [mail] = &mails[..] else {
        panic!("{} mails", mails.len())
    };
    assert_eq!(mail.idempotency_key, format!("wishes-alert-{}", alert.id));
    assert_eq!(
        (mail.to.as_str(), mail.kind.as_str()),
        ("ann@mail.example", "product-alert")
    );
    assert_eq!(mail.subject, "Znów w sprzedaży: A product");
    assert!(mail.body.contains("10,00 PLN"), "{}", mail.body);
    assert_eq!((k.open("ann").await, k.count(WAITING).await), (0, 0));
    let ended = "SELECT count(*) FROM wishes.alerts WHERE ended_as = 'mailed'";
    assert_eq!(k.count(ended).await, 1);

    let year = "SELECT count(*) FROM wishes.stop_tokens \
                 WHERE expires_at BETWEEN now() + interval '364 days' AND now() + interval '365 days'";
    assert_eq!(k.count(year).await, 1, "the mail says 365 days");
    k.met("ann").await;
    k.met("bob").await;
    k.svc.stop_alerts_by_link(token_in(mail)).await.unwrap();
    assert_eq!((k.open("ann").await, k.open("bob").await), (0, 1));
    k.done().await;
}

#[tokio::test]
async fn a_worker_that_dies_before_the_hand_over_is_taken_over_and_one_that_is_late_sends_nothing() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    k.met("ann").await;
    let late = k.claim().await;
    assert!(k.svc.claim_mail().await.unwrap().is_none());
    k.later(LEASE.as_secs_f64()).await;
    let taker = k.claim().await;
    assert_eq!(k.send(&late).await, Outcome::Lost);
    assert_eq!(
        k.count(WAITING).await,
        1,
        "the late worker leaves the lease of the other alone"
    );
    assert_eq!(k.send(&taker).await, Outcome::Sent);
    assert_eq!(k.mailed().await, ["ann"]);
    k.done().await;
}

/// The worker does not learn that its commit went through, and tries again.
#[tokio::test]
async fn a_repeat_after_the_hand_over_sends_nothing_and_a_restored_job_keeps_its_key() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let alert = k.met("ann").await;
    let job = k.claim().await;
    assert_eq!(k.send(&job).await, Outcome::Sent);
    assert_eq!(k.send(&job).await, Outcome::Lost);
    k.later(LEASE.as_secs_f64()).await;
    assert_eq!(k.svc.send_mails().await.unwrap(), 0);
    assert_eq!(k.mailed().await, ["ann"]);

    k.run("UPDATE wishes.alerts SET ended_at = NULL, ended_as = NULL").await;
    k.notice_all().await;
    assert_eq!(k.svc.send_mails().await.unwrap(), 1);
    let mails = k.mails().await;
    let key = format!("wishes-alert-{}", alert.id);
    assert!(mails.len() == 2 && mails.iter().all(|m| m.idempotency_key == key));
    k.met("ann").await;
    k.svc.stop_alerts_by_link(token_in(&mails[0])).await.unwrap();
    assert_eq!(k.open("ann").await, 0, "the link of the mail that arrived works");
    k.done().await;
}

#[tokio::test]
async fn an_address_that_lost_its_verification_gets_nothing_until_it_is_verified_again() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let alert = k.met("ann").await;
    k.contacts.sets("ann", false, "en");
    let unverified = Some("the user's address is not verified".to_string());
    for (attempt, pause) in [(1, 60.0), (2, 120.0), (3, 240.0)] {
        assert_eq!(k.svc.send_mails().await.unwrap(), 0);
        let (attempts, reason, seconds) = k.waits(&alert).await;
        assert_eq!((attempts, reason), (attempt, unverified.clone()));
        assert!((pause - 30.0..=pause).contains(&seconds), "{seconds}");
        k.later(pause).await;
    }
    k.contacts.of.lock().unwrap().remove("ann");
    k.run("UPDATE wishes.alert_mails SET attempts = 2000000000").await;
    assert_eq!(k.svc.send_mails().await.unwrap(), 0);
    let (_, reason, seconds) = k.waits(&alert).await;
    assert_eq!(reason.as_deref(), Some("the user has no address"));
    assert!((21_500.0..=21_600.0).contains(&seconds), "{seconds}");
    assert_eq!((k.open("ann").await, k.mails().await.len()), (1, 0));

    k.later(21_600.0).await;
    k.contacts.sets("ann", true, "en");
    assert_eq!(k.svc.send_mails().await.unwrap(), 1);
    k.done().await;
}

#[tokio::test]
async fn users_without_an_address_at_the_head_of_the_queue_do_not_hold_up_the_others() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = uuid(&k.pool).await;
    k.store.sells(&product, PRICE, 0);
    for i in 0..MAILS_PER_PASS + 5 {
        k.ask(&format!("nobody-{i}"), &product, AlertKind::Stock, None).await;
    }
    for user in ["older", "newer"] {
        k.contacts.sets(user, true, "en");
        k.ask(user, &product, AlertKind::Stock, None).await;
    }
    k.store.sells(&product, PRICE, 9);
    k.notice_all().await;
    let svc = k.process(limit(2));
    assert_eq!(svc.send_mails().await.unwrap(), 0);
    k.later(60.0).await;
    assert_eq!(
        svc.send_mails().await.unwrap(),
        2,
        "those put off are due again, behind the others"
    );
    assert_eq!(k.mailed().await, ["older", "newer"], "and used up nothing of the limit");
    k.done().await;
}

#[tokio::test]
async fn when_the_one_piece_is_sold_the_other_alerts_wait_for_two_good_reads_again() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = uuid(&k.pool).await;
    k.store.sells(&product, PRICE, 0);
    for user in ["first", "second", "third"] {
        k.contacts.sets(user, true, "en");
        k.ask(user, &product, AlertKind::Stock, None).await;
    }
    k.store.sells(&product, PRICE, 1);
    let read = async || {
        k.run(
            "UPDATE wishes.watched_products SET due_at = now(), buyable_since = buyable_since - interval '1 hour'; \
             UPDATE wishes.alerts SET asked_at = asked_at - interval '1 hour'",
        )
        .await;
        k.svc.notice().await.unwrap();
    };
    read().await;
    read().await;
    assert_eq!(k.count(WAITING).await, 3);
    let job = k.claim().await;
    assert_eq!(k.send(&job).await, Outcome::Sent);

    // Somebody else still waits for the product, so it is watched, and a read of it is under way.
    k.ask("fourth", &product, AlertKind::Price, Some(1)).await;
    k.run("SELECT wishes.watch_products(); UPDATE wishes.watched_products SET due_at = now(), buyable_since = now()")
        .await;
    let under_way = k.svc.claim_products().await.unwrap().unwrap();
    k.store.sells(&product, PRICE, 0);
    assert_eq!(k.svc.send_mails().await.unwrap(), 0);
    assert_eq!(
        (k.count(WAITING).await, k.mailed().await),
        (0, vec!["first".to_string()])
    );
    k.store.sells(&product, PRICE, 1);
    k.svc.read_claimed(under_way).await.unwrap();
    let known = "SELECT count(*) FROM wishes.watched_products WHERE buyable_since IS NOT NULL";
    assert_eq!(k.count(known).await, 0);

    read().await;
    assert_eq!(k.count(WAITING).await, 0);
    read().await;
    assert_eq!(k.count(WAITING).await, 2);
    assert_eq!(k.svc.send_mails().await.unwrap(), 2);
    assert_eq!(k.mailed().await, ["first", "second", "third"]);
    k.done().await;
}

#[tokio::test]
async fn a_price_that_rose_again_puts_the_alert_back_and_the_product_stays_known_as_back() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let product = uuid(&k.pool).await;
    k.store.sells(&product, PRICE, 5);
    for (user, target) in [("any", None), ("target", Some(900))] {
        k.contacts.sets(user, true, "en");
        k.ask(user, &product, AlertKind::Price, target).await;
    }
    k.svc.notice().await.unwrap();
    k.notice_all().await;
    k.store.sells(&product, 901, 5);
    assert_eq!(k.svc.send_mails().await.unwrap(), 1);
    assert_eq!((k.mailed().await, k.count(WAITING).await), (vec!["any".to_string()], 0));
    let known = "SELECT count(*) FROM wishes.watched_products WHERE buyable_since IS NOT NULL";
    assert_eq!(k.count(known).await, 1);

    k.notice_all().await;
    k.store.sells(&product, 900, 5);
    k.store.checks.lock().unwrap().get_mut(&product).unwrap().currency = "EUR".into();
    assert_eq!(k.svc.send_mails().await.unwrap(), 0);
    k.notice_all().await;
    k.store.sells(&product, 900, 5);
    assert_eq!(k.svc.send_mails().await.unwrap(), 1);
    assert!(k.mails().await[1].body.contains("9.00 PLN"));
    k.done().await;
}

#[tokio::test]
async fn a_store_or_accounts_that_is_away_ends_the_pass_and_puts_one_mail_off() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let first = k.met("ann").await;
    let second = k.met("bob").await;
    for down in [Status::Unavailable, Status::NotFound, Status::Internal] {
        for (fails, alert, reason) in [
            (&k.store.fails, &first, "store did not answer"),
            (&k.contacts.fails, &second, "accounts did not answer"),
        ] {
            *fails.lock().unwrap() = Some(down);
            assert_eq!(k.svc.send_mails().await.unwrap(), 0);
            *fails.lock().unwrap() = None;
            assert_eq!(k.waits(alert).await.1.as_deref(), Some(reason));
        }
        k.later(15.0 * 60.0).await;
    }
    let gone = k.store.checks.lock().unwrap().remove(&first.product_id).unwrap();
    assert_eq!(k.svc.send_mails().await.unwrap(), 1);
    assert_eq!(
        k.waits(&first).await.1.as_deref(),
        Some("store does not know the product")
    );
    k.store.checks.lock().unwrap().insert(first.product_id.clone(), gone);
    k.later(6.0 * 3600.0).await;
    assert_eq!(k.svc.send_mails().await.unwrap(), 1);
    assert_eq!(k.mailed().await, ["bob", "ann"]);
    k.done().await;
}

#[tokio::test]
async fn an_alert_stopped_replaced_or_of_a_deleted_user_sends_nothing_while_its_job_waits_or_runs() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    for waits in [true, false] {
        for user in ["stops", "asks-again", "deleted"] {
            let user = format!("{user}-{waits}");
            let alert = k.met(&user).await;
            let job = if waits { None } else { Some(k.claim().await) };
            if user.starts_with("stops") {
                k.svc.stop_alert(me(&user), alert.id.clone()).await.unwrap();
            } else if user.starts_with("deleted") {
                k.delete_user(&user).await;
            } else {
                k.run("UPDATE wishes.alerts SET kind = 'price', asked_price = 5000, currency = 'PLN' WHERE ended_at IS NULL")
                    .await;
                k.ask(&user, &alert.product_id, AlertKind::Price, Some(1)).await;
            }
            match job {
                Some(job) => assert_eq!(k.send(&job).await, Outcome::Lost, "{user}"),
                None => assert_eq!(k.svc.send_mails().await.unwrap(), 0, "{user}"),
            }
            assert_eq!(k.mails().await.len(), 0, "{user}");
            k.run("DELETE FROM wishes.alerts").await;
        }
    }
    assert_eq!(k.count("SELECT count(*) FROM wishes.stop_tokens").await, 0);
    k.done().await;
}

/// The stop commits after the product and the address were read.
#[tokio::test]
async fn a_stop_or_a_tombstone_that_commits_before_the_hand_over_wins() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    for user in ["stops", "deleted"] {
        let alert = k.met(user).await;
        let job = k.claim().await;
        let mut other = k.pool.begin().await.unwrap();
        sqlx::query("SELECT wishes.lock_user($1)")
            .bind(user)
            .execute(&mut *other)
            .await
            .unwrap();
        let sending = {
            let (svc, job) = (k.svc.clone(), job.clone());
            tokio::spawn(async move { svc.run_mail(svc.shop.as_ref().unwrap(), &job).await.unwrap() })
        };
        let blocked = "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                          AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";
        while k.count(blocked).await == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        if user == "stops" {
            sqlx::query("SELECT wishes.stop_alert($1, $2)")
                .bind(user)
                .bind(&alert.id)
                .execute(&mut *other)
                .await
                .unwrap();
        } else {
            plant_purged_user(&mut other, user).await.unwrap();
        }
        other.commit().await.unwrap();
        assert_eq!(sending.await.unwrap(), Outcome::Lost, "{user}");
    }
    assert_eq!(k.mails().await.len(), 0);
    let left = "SELECT (SELECT count(*) FROM wishes.stop_tokens) + (SELECT count(*) FROM wishes.mail_quota)";
    assert_eq!(k.count(left).await, 0);
    k.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hourly_limit_holds_over_two_processes_a_restart_and_a_purge() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    let users = ["a", "b", "c", "d", "e", "f"];
    for user in users {
        k.met(user).await;
    }
    let (one, two) = (k.process(limit(3)), k.process(limit(3)));
    let (a, b) = tokio::join!(one.send_mails(), two.send_mails());
    assert_eq!(a.unwrap() + b.unwrap(), 3);
    let waiting = "SELECT count(*) FROM wishes.alert_mails WHERE next_attempt_at <= now() AND last_error IS NULL";
    assert_eq!(k.count(waiting).await, 3, "the others keep their place");

    let mailed = k.mailed().await;
    k.delete_user(&mailed[0]).await;
    let mut conn = k.pool.acquire().await.unwrap();
    sweep_purged_users(&mut conn).await.unwrap();
    drop(conn);
    k.later(3_500.0).await;
    let restarted = k.process(limit(3));
    assert_eq!(restarted.send_mails().await.unwrap(), 0);
    k.later(200.0).await;
    assert_eq!(restarted.send_mails().await.unwrap(), 3);
    let mut all = k.mailed().await;
    all.sort();
    assert_eq!(all, users);
    k.done().await;
}

/// Both mails were claimed while there was room for one.
#[tokio::test]
async fn a_mail_over_the_limit_goes_back_to_its_place() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    k.met("ann").await;
    let alert = k.met("bob").await;
    let svc = k.process(limit(1));
    let due = "SELECT extract(epoch FROM next_attempt_at)::float8 FROM wishes.alert_mails WHERE alert_id = $1";
    let due = async || -> f64 {
        sqlx::query_scalar(due)
            .bind(&alert.id)
            .fetch_one(&k.pool)
            .await
            .unwrap()
    };
    let before = due().await;
    let (first, second) = (k.claim().await, k.claim().await);
    let shop = svc.shop.as_ref().unwrap();
    assert_eq!(svc.run_mail(shop, &first).await.unwrap(), Outcome::Sent);
    assert_eq!(svc.run_mail(shop, &second).await.unwrap(), Outcome::Limited);
    assert_eq!((due().await, k.waits(&alert).await.0), (before, 0));
    assert_eq!((k.open("bob").await, k.mailed().await), (1, vec!["ann".to_string()]));
    assert_eq!(k.count("SELECT count(*) FROM wishes.stop_tokens").await, 1);
    k.done().await;
}

#[tokio::test]
async fn without_the_shops_address_or_with_the_mails_off_none_goes_and_the_alerts_wait() {
    let Some(shared) = test_pool().await else { return };
    let k = Kit::new(&shared).await;
    k.met("ann").await;
    let off = k.process(Sending { on: false, per_hour: 9 });
    assert_eq!(off.send_mails().await.unwrap(), 0);
    let nowhere = Service::new(k.pool.clone(), None);
    assert_eq!(nowhere.send_mails().await.unwrap(), 0);
    assert_eq!((k.count(WAITING).await, k.mails().await.len()), (1, 0));
    assert_eq!(k.svc.send_mails().await.unwrap(), 1);
    k.done().await;
}

#[test]
fn the_settings_are_a_switch_and_a_whole_number() {
    assert_eq!(Sending::parse("", " ").unwrap(), limit(100));
    for on in ["1", "true", " Yes ", "on"] {
        assert!(Sending::parse(on, "").unwrap().on, "{on}");
    }
    for off in ["0", "false", "no", "OFF"] {
        assert!(!Sending::parse(off, "").unwrap().on, "{off}");
    }
    assert_eq!(Sending::parse("on", "7").unwrap(), limit(7));
    let e = Sending::parse("maybe", "").unwrap_err().to_string();
    assert!(e.contains("invalid WISHES_ALERT_MAILS "), "{e}");
    for bad in ["0", "-1", "1000001", "2.5", "many"] {
        let e = Sending::parse("", bad).unwrap_err().to_string();
        assert!(e.contains("WISHES_ALERT_MAILS_PER_HOUR"), "{bad}: {e}");
    }
}
