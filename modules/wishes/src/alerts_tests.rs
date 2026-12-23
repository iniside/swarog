use std::sync::Arc;

use opsapi::{Error, Identity, Status};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use testdb::test_pool;
use wishesapi::{Alert, AlertKind, Alerts, MAX_ALERTS};

use crate::purge::plant_purged_user;
use crate::test_support::{alerts_over, uuid, FakeStore};
use crate::Service;

const SHOP: &str = "https://shop.example/kovan/";
const PRICE: i64 = 1_000;

/// One user of a shop that takes alerts, over a scripted store.
struct Kit {
    pool: PgPool,
    store: Arc<FakeStore>,
    svc: Arc<Service>,
    user: String,
}

impl Kit {
    async fn new(pool: &PgPool) -> Kit {
        let store = Arc::new(FakeStore::default());
        Kit {
            pool: pool.clone(),
            svc: alerts_over(pool, store.clone(), Some(SHOP)).await,
            store,
            user: uuid(pool).await,
        }
    }

    /// Another user of the same shop.
    async fn neighbour(&self) -> Kit {
        Kit {
            pool: self.pool.clone(),
            store: self.store.clone(),
            svc: self.svc.clone(),
            user: uuid(&self.pool).await,
        }
    }

    /// A new product at [`PRICE`] with `available` pieces.
    async fn product(&self, available: i64) -> String {
        let product = uuid(&self.pool).await;
        self.store.sells(&product, PRICE, available);
        product
    }

    fn me(&self) -> Identity {
        Identity::user(self.user.clone())
    }

    async fn ask(&self, product: &str, kind: AlertKind, target: Option<i64>) -> Result<Alert, Error> {
        self.svc.ask_alert(self.me(), product.into(), Some(kind), target).await
    }

    async fn open(&self) -> Vec<Alert> {
        self.svc.my_alerts(self.me()).await.unwrap().items
    }

    /// Ends the alert as sending its mail does.
    async fn mailed(&self, alert: &Alert) {
        sqlx::query("UPDATE wishes.alerts SET ended_at = now(), ended_as = 'mailed' WHERE id = $1")
            .bind(&alert.id)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// The token of a stop link as an alert mail carries it.
    async fn token(&self) -> String {
        let token: String = sqlx::query_scalar(
            "SELECT left(replace(gen_random_uuid()::text || gen_random_uuid()::text, '-', '_'), 43)",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap();
        assert!(self.keep_token(&token).await);
        token
    }

    async fn keep_token(&self, token: &str) -> bool {
        sqlx::query_scalar("SELECT wishes.add_stop_token($1, $2)")
            .bind(&self.user)
            .bind(Sha256::digest(token.as_bytes()).to_vec())
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn stop_by_link(&self, token: &str) -> Result<(), Error> {
        self.svc.stop_alerts_by_link(token.into()).await
    }

    async fn delete_user(&self) {
        let mut tx = self.pool.begin().await.unwrap();
        plant_purged_user(&mut tx, &self.user).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn done(self) {
        for sql in [
            "DELETE FROM wishes.alerts WHERE user_id = $1",
            "DELETE FROM wishes.stop_tokens WHERE user_id = $1",
            "DELETE FROM wishes.purged_users WHERE user_id = $1",
        ] {
            sqlx::query(sql).bind(&self.user).execute(&self.pool).await.unwrap();
        }
    }
}

fn refusal<T: std::fmt::Debug>(answer: Result<T, Error>) -> (Status, String) {
    let e = answer.unwrap_err();
    (e.status, e.msg)
}

fn status<T: std::fmt::Debug>(answer: Result<T, Error>) -> Status {
    refusal(answer).0
}

#[tokio::test]
async fn the_same_alert_twice_is_one_and_after_its_mail_it_is_a_new_one() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(0).await;

    let stock = k.ask(&product, AlertKind::Stock, None).await.unwrap();
    assert_eq!(
        (stock.price, stock.currency.as_deref(), stock.target),
        (None, None, None)
    );
    let price = k.ask(&product.to_uppercase(), AlertKind::Price, None).await.unwrap();
    assert_eq!(price.product_id, product);
    assert_eq!((price.price, price.currency.as_deref()), (Some(PRICE), Some("PLN")));

    k.store.sells(&product, PRICE + 500, 0);
    assert_eq!(k.ask(&product, AlertKind::Stock, None).await.unwrap(), stock);
    assert_eq!(k.ask(&product, AlertKind::Price, None).await.unwrap(), price);
    assert_eq!(k.open().await, [price.clone(), stock.clone()]);

    k.mailed(&stock).await;
    assert_eq!(k.open().await, std::slice::from_ref(&price));
    let again = k.ask(&product, AlertKind::Stock, None).await.unwrap();
    assert_ne!(again.id, stock.id);
    assert_eq!(k.open().await, [again, price]);
    k.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_alert_from_two_devices_at_one_moment_is_one() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(0).await;
    let ask = || k.ask(&product, AlertKind::Stock, None);
    let (a, b, c) = tokio::join!(ask(), ask(), ask());
    let a = a.unwrap();
    assert_eq!((&b.unwrap(), &c.unwrap()), (&a, &a));
    assert_eq!(k.open().await, [a]);
    k.done().await;
}

#[tokio::test]
async fn another_target_takes_the_place_of_the_first_under_a_new_id_and_the_price_now() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(3).await;
    let first = k.ask(&product, AlertKind::Price, Some(900)).await.unwrap();
    assert_eq!(k.ask(&product, AlertKind::Price, Some(900)).await.unwrap(), first);

    k.store.sells(&product, 950, 3);
    let second = k.ask(&product, AlertKind::Price, Some(800)).await.unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!((second.target, second.price), (Some(800), Some(950)));
    let any = k.ask(&product, AlertKind::Price, None).await.unwrap();
    assert_eq!(any.target, None);
    assert_eq!(k.open().await, [any]);
    k.done().await;
}

/// The pass that ends the alert in the old currency has not run yet.
#[tokio::test]
async fn the_same_target_after_a_change_of_currency_takes_the_place_of_the_open_alert() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(3).await;
    let euros = |price: i64| {
        let mut checks = k.store.checks.lock().unwrap();
        let check = checks.get_mut(&product).unwrap();
        (check.price, check.currency) = (price, "EUR".into());
    };
    for target in [Some(900), None] {
        k.store.sells(&product, PRICE, 3);
        let zloty = k.ask(&product, AlertKind::Price, target).await.unwrap();
        if target.is_some() {
            euros(250);
            let too_high = k.ask(&product, AlertKind::Price, target).await;
            assert_eq!(
                status(too_high),
                Status::Invalid,
                "the open one waits for 900 PLN, not EUR"
            );
        }
        euros(2_000);
        let again = k.ask(&product, AlertKind::Price, target).await.unwrap();
        assert_ne!(again.id, zloty.id);
        assert_eq!((again.price, again.currency.as_deref()), (Some(2_000), Some("EUR")));
        assert_eq!(k.ask(&product, AlertKind::Price, target).await.unwrap(), again);
        assert_eq!(k.open().await, [again]);
    }
    k.done().await;
}

#[tokio::test]
async fn an_alert_with_nothing_to_wait_for_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(1).await;
    assert_eq!(status(k.ask(&product, AlertKind::Stock, None).await), Status::Conflict);
    for target in [PRICE + 1, PRICE, 0, -1] {
        let refused = k.ask(&product, AlertKind::Price, Some(target)).await;
        assert_eq!(status(refused), Status::Invalid, "{target}");
    }
    let no_kind = k.svc.ask_alert(k.me(), product.clone(), None, None).await;
    assert_eq!(status(no_kind), Status::Invalid);
    for unknown in [uuid(&pool).await.as_str(), "no-id", ""] {
        assert_eq!(status(k.ask(unknown, AlertKind::Price, None).await), Status::NotFound);
    }
    assert!(k.open().await.is_empty());

    // Pieces of a product that is off sale cannot be bought.
    k.store.sets(&product, PRICE, 1, false);
    let target = k.ask(&product, AlertKind::Stock, Some(1)).await;
    assert_eq!(status(target), Status::Invalid);
    let stock = k.ask(&product, AlertKind::Stock, None).await.unwrap();
    assert_eq!(k.open().await, [stock]);
    k.done().await;
}

/// The product came back, or its price fell, before the pass that notices it.
#[tokio::test]
async fn an_open_alert_is_answered_also_when_there_is_nothing_to_wait_for_any_more() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(0).await;
    let stock = k.ask(&product, AlertKind::Stock, None).await.unwrap();
    let price = k.ask(&product, AlertKind::Price, Some(900)).await.unwrap();

    k.store.sells(&product, 850, 2);
    assert_eq!(k.ask(&product, AlertKind::Stock, None).await.unwrap(), stock);
    assert_eq!(k.ask(&product, AlertKind::Price, Some(900)).await.unwrap(), price);
    let other_target = k.ask(&product, AlertKind::Price, Some(870)).await;
    assert_eq!(status(other_target), Status::Invalid);
    let neighbour = k.neighbour().await.ask(&product, AlertKind::Stock, None).await;
    assert_eq!(status(neighbour), Status::Conflict);
    assert_eq!(k.open().await, [price, stock]);
    k.done().await;
}

#[tokio::test]
async fn a_store_that_does_not_answer_and_one_too_old_are_both_a_reason_to_try_again() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(0).await;
    for down in [Status::Unavailable, Status::NotFound, Status::Internal] {
        *k.store.fails.lock().unwrap() = Some(down);
        assert_eq!(
            status(k.ask(&product, AlertKind::Stock, None).await),
            Status::Unavailable
        );
    }
    assert!(k.open().await.is_empty());
    k.done().await;
}

#[tokio::test]
async fn a_shop_without_its_address_takes_no_alert_but_lists_and_stops_them() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(0).await;
    let alert = k.ask(&product, AlertKind::Stock, None).await.unwrap();
    assert!(k.svc.my_alerts(k.me()).await.unwrap().can_ask);

    let off = alerts_over(&pool, k.store.clone(), None).await;
    let asked = off.ask_alert(k.me(), product, Some(AlertKind::Price), None).await;
    assert_eq!(refusal(asked), (Status::Conflict, "this shop takes no alerts".into()));
    let mine = off.my_alerts(k.me()).await.unwrap();
    assert_eq!((mine.can_ask, mine.items), (false, vec![alert.clone()]));
    off.stop_alert(k.me(), alert.id).await.unwrap();
    assert!(k.open().await.is_empty());
    k.done().await;
}

#[tokio::test]
async fn only_open_alerts_count_toward_the_cap() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let mut alerts = Vec::new();
    for _ in 0..MAX_ALERTS {
        let product = k.product(0).await;
        alerts.push(k.ask(&product, AlertKind::Price, None).await.unwrap());
    }
    let one_more = k.product(0).await;
    assert_eq!(status(k.ask(&one_more, AlertKind::Stock, None).await), Status::Conflict);
    let kept = k.ask(&alerts[0].product_id, AlertKind::Price, None).await.unwrap();
    assert_eq!(kept, alerts[0]);
    k.ask(&alerts[0].product_id, AlertKind::Price, Some(1)).await.unwrap();
    assert_eq!(k.open().await.len(), MAX_ALERTS);

    k.mailed(&alerts[1]).await;
    k.ask(&one_more, AlertKind::Stock, None).await.unwrap();
    assert_eq!(status(k.ask(&one_more, AlertKind::Price, None).await), Status::Conflict);
    k.done().await;
}

#[tokio::test]
async fn a_user_stops_their_own_alert_and_no_other() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let other = k.neighbour().await;
    let product = k.product(0).await;
    let mine = k.ask(&product, AlertKind::Stock, None).await.unwrap();
    let theirs = other.ask(&product, AlertKind::Stock, None).await.unwrap();

    for id in [theirs.id.as_str(), "no-id", &uuid(&pool).await] {
        k.svc.stop_alert(k.me(), id.into()).await.unwrap();
    }
    assert_eq!(k.open().await, std::slice::from_ref(&mine));
    assert_eq!(other.open().await, std::slice::from_ref(&theirs));
    k.svc.stop_alert(k.me(), mine.id.clone()).await.unwrap();
    k.svc.stop_alert(k.me(), mine.id).await.unwrap();
    assert!(k.open().await.is_empty());
    assert_eq!(other.open().await, [theirs]);
    k.done().await;
    other.done().await;
}

#[tokio::test]
async fn the_link_of_an_ended_alert_stops_every_open_one_of_its_user_and_of_nobody_else() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let other = k.neighbour().await;
    let product = k.product(0).await;
    let first = k.ask(&product, AlertKind::Stock, None).await.unwrap();
    let token = k.token().await;
    k.mailed(&first).await;
    for kind in [AlertKind::Stock, AlertKind::Price] {
        k.ask(&product, kind, None).await.unwrap();
        other.ask(&product, kind, None).await.unwrap();
    }

    k.stop_by_link(&token).await.unwrap();
    assert!(k.open().await.is_empty());
    assert_eq!(other.open().await.len(), 2);
    let ended: Vec<String> = sqlx::query_scalar("SELECT id FROM wishes.alerts WHERE user_id = $1")
        .bind(&k.user)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(ended, [first.id], "the mailed alert stays as it was");

    k.ask(&product, AlertKind::Stock, None).await.unwrap();
    k.stop_by_link(&token).await.unwrap();
    k.stop_by_link(&token).await.unwrap();
    assert!(k.open().await.is_empty());
    k.done().await;
    other.done().await;
}

#[tokio::test]
async fn every_dead_link_gets_one_answer_and_stops_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let deleted = k.neighbour().await;
    let product = k.product(0).await;
    let alert = k.ask(&product, AlertKind::Stock, None).await.unwrap();
    let old = k.token().await;
    sqlx::query("UPDATE wishes.stop_tokens SET expires_at = now() WHERE user_id = $1")
        .bind(&k.user)
        .execute(&pool)
        .await
        .unwrap();
    let of_a_deleted_user = deleted.token().await;
    deleted.delete_user().await;
    let digest = format!("{:x}", Sha256::digest(old.as_bytes()));

    let wrong = "A".repeat(43);
    let too_long = "A".repeat(10_000);
    for dead in [
        old.as_str(),
        &of_a_deleted_user,
        &wrong,
        &digest,
        &too_long,
        "",
        &format!("{}'", &wrong[1..]),
        &alert.id,
    ] {
        assert_eq!(
            refusal(k.stop_by_link(dead).await),
            (Status::NotFound, "this link is not valid any more".into()),
            "{dead}"
        );
    }
    assert_eq!(k.open().await, [alert]);
    k.done().await;
    deleted.done().await;
}

#[tokio::test]
async fn a_deleted_user_has_no_alerts_and_gets_none_and_no_link() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(0).await;
    k.ask(&product, AlertKind::Stock, None).await.unwrap();
    k.delete_user().await;
    assert!(k.open().await.is_empty());
    for kind in [AlertKind::Stock, AlertKind::Price] {
        assert_eq!(status(k.ask(&product, kind, None).await), Status::Forbidden);
    }
    assert!(!k.keep_token(&"B".repeat(43)).await);
    k.done().await;
}

/// The deletion holds the user's lock and has not committed when the alert is asked for: a tombstone looked for
/// before the lock, or in one statement with it, would be missed.
#[tokio::test(flavor = "multi_thread")]
async fn an_alert_asked_for_while_the_user_is_being_deleted_is_not_kept() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.product(0).await;
    let mut deletion = pool.begin().await.unwrap();
    plant_purged_user(&mut deletion, &k.user).await.unwrap();
    let release = async {
        let waiting = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                        WHERE datname = current_database() AND pg_backend_pid() = ANY (pg_blocking_pids(pid)))";
        let wait = async {
            while !sqlx::query_scalar::<_, bool>(waiting)
                .fetch_one(&mut *deletion)
                .await
                .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), wait)
            .await
            .expect("the alert waits for the deletion");
        deletion.commit().await.unwrap();
    };
    let (asked, ()) = tokio::join!(k.ask(&product, AlertKind::Stock, None), release);
    assert_eq!(status(asked), Status::Forbidden);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM wishes.alerts WHERE user_id = $1")
        .bind(&k.user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 0);
    k.done().await;
}
