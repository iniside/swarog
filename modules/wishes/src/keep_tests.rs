use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use testdb::test_pool;
use wishesapi::{ImportAnswer, Wish, Wishlist, MAX_IMPORT_PRODUCTS, MAX_WISHES};

use crate::purge::plant_purged_user;
use crate::test_support::{drop_database, own_database, plant, products_of, uuid, wishlist_over, FakeStore};

/// One user with the module over a scripted store.
struct Kit {
    pool: PgPool,
    store: Arc<FakeStore>,
    wishlist: Arc<dyn Wishlist>,
    user: String,
}

impl Kit {
    async fn new(pool: &PgPool) -> Kit {
        let store = Arc::new(FakeStore::default());
        Kit {
            pool: pool.clone(),
            wishlist: wishlist_over(pool, store.clone()).await,
            store,
            user: uuid(pool).await,
        }
    }

    /// New products of one family.
    async fn family(&self, size: i64) -> Vec<String> {
        let family: Vec<String> = sqlx::query_scalar("SELECT gen_random_uuid()::text FROM generate_series(1, $1)")
            .bind(size)
            .fetch_all(&self.pool)
            .await
            .unwrap();
        self.store.families.lock().unwrap().push(family.clone());
        family
    }

    /// New products, each a family of its own.
    async fn products(&self, count: usize) -> Vec<String> {
        let mut products = Vec::new();
        for _ in 0..count {
            products.extend(self.family(1).await);
        }
        products
    }

    fn me(&self) -> Identity {
        Identity::user(self.user.clone())
    }

    async fn add(&self, product: &str) -> Result<Wish, Error> {
        self.wishlist.add_wish(self.me(), product.into()).await
    }

    async fn remove(&self, product: &str) -> Result<(), Error> {
        self.wishlist.remove_wish(self.me(), product.into()).await
    }

    async fn import(&self, products: &[String]) -> Result<ImportAnswer, Error> {
        self.wishlist.import_wishes(self.me(), products.to_vec()).await
    }

    async fn list(&self) -> Vec<String> {
        products_of(&self.wishlist, &self.user).await
    }

    async fn plant(&self, products: &[String]) {
        for (at, product) in products.iter().enumerate() {
            plant(&self.pool, &self.user, product, at as i64).await;
        }
    }

    /// Runs both calls against each other: each has asked the store and waits for the user's lock before
    /// either may go on.
    async fn at_once<A, B>(&self, one: impl Future<Output = A>, two: impl Future<Output = B>) -> (A, B) {
        let mut gate = self.pool.begin().await.unwrap();
        sqlx::query("SELECT wishes.lock_user($1)")
            .bind(&self.user)
            .execute(&mut *gate)
            .await
            .unwrap();
        let release = async {
            let waiting = "SELECT count(*) FROM pg_locks w JOIN pg_locks h \
                             ON (h.locktype, h.database, h.classid, h.objid, h.objsubid) \
                              = (w.locktype, w.database, w.classid, w.objid, w.objsubid) \
                          WHERE w.locktype = 'advisory' AND NOT w.granted AND h.granted AND h.pid = pg_backend_pid()";
            let both_wait = async {
                while sqlx::query_scalar::<_, i64>(waiting)
                    .fetch_one(&mut *gate)
                    .await
                    .unwrap()
                    < 2
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(30), both_wait)
                .await
                .expect("both calls wait for the user's lock");
            gate.commit().await.unwrap();
        };
        let (one, two, ()) = tokio::join!(one, two, release);
        (one, two)
    }

    async fn done(self) {
        sqlx::query("DELETE FROM wishes.items WHERE user_id = $1")
            .bind(&self.user)
            .execute(&self.pool)
            .await
            .unwrap();
    }
}

fn status<T: std::fmt::Debug>(answer: Result<T, Error>) -> Status {
    answer.unwrap_err().status
}

fn all_fit() -> ImportAnswer {
    ImportAnswer::default()
}

#[tokio::test]
async fn a_family_is_one_wish_and_a_repeat_answers_the_same() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let family = k.family(2).await;
    let other = k.products(1).await.remove(0);

    let first = k.add(&family[0]).await.unwrap();
    assert_eq!(first.product_id, family[0]);
    assert_eq!(k.add(&family[0].to_uppercase()).await.unwrap(), first);
    assert_eq!(
        k.add(&family[1]).await.unwrap(),
        first,
        "the wish of the family is told"
    );
    k.add(&other).await.unwrap();
    assert_eq!(k.list().await, [other.clone(), family[0].clone()]);

    assert_eq!(status(k.add(&uuid(&pool).await).await), Status::NotFound);
    assert_eq!(status(k.add("nul\0").await), Status::NotFound);
    assert_eq!(k.list().await.len(), 2);
    k.done().await;
}

#[tokio::test]
async fn products_whose_families_joined_later_stay_and_leave_together() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let joined = k.family(3).await;
    let other = k.products(1).await.remove(0);
    let forgotten = uuid(&pool).await;
    k.plant(&[joined[0].clone(), joined[1].clone(), other.clone(), forgotten.clone()])
        .await;
    let stranger = uuid(&pool).await;
    plant(&pool, &stranger, &joined[0], 0).await;

    assert_eq!(k.add(&joined[1]).await.unwrap().product_id, joined[1]);
    assert_eq!(k.import(&joined).await.unwrap(), all_fit());
    assert_eq!(k.list().await.len(), 4);

    k.remove(&joined[2]).await.unwrap();
    assert_eq!(k.list().await, [forgotten.clone(), other.clone()]);
    k.remove(&forgotten).await.unwrap();
    k.remove("not-an-id").await.unwrap();
    k.remove(&joined[0]).await.unwrap();
    assert_eq!(k.list().await, [other]);
    assert_eq!(products_of(&k.wishlist, &stranger).await, [joined[0].clone()]);

    sqlx::query("DELETE FROM wishes.items WHERE user_id = $1")
        .bind(&stranger)
        .execute(&pool)
        .await
        .unwrap();
    k.done().await;
}

#[tokio::test]
async fn a_product_a_delivery_method_is_sold_as_is_no_wish_but_can_be_taken_off() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let parcel = k.products(1).await;
    k.add(&parcel[0]).await.unwrap();
    *k.store.no_goods.lock().unwrap() = parcel.clone();
    let lamp = k.products(1).await;
    assert_eq!(k.import(&lamp).await.unwrap(), all_fit());
    k.remove(&parcel[0]).await.unwrap();
    assert_eq!(status(k.add(&parcel[0]).await), Status::NotFound);
    assert_eq!(k.import(&parcel).await.unwrap().unknown, parcel);
    assert_eq!(k.list().await, lamp);
    k.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_devices_at_one_moment_keep_one_product_of_a_family_and_stay_within_the_cap() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let family = k.family(2).await;
    let (one, two) = k.at_once(k.add(&family[0]), k.add(&family[1])).await;
    assert_eq!(one.unwrap(), two.unwrap());
    assert_eq!(k.list().await.len(), 1);

    let rest = k.products(MAX_WISHES - 2).await;
    k.plant(&rest).await;
    let last = k.products(2).await;
    let (one, two) = k.at_once(k.add(&last[0]), k.add(&last[1])).await;
    let refused = [one, two].into_iter().filter_map(Result::err).collect::<Vec<_>>();
    assert_eq!(refused.iter().map(|e| e.status).collect::<Vec<_>>(), [Status::Conflict]);
    assert_eq!(k.list().await.len(), MAX_WISHES);

    assert!(k.add(&family[1]).await.is_ok(), "its family is on the full list");
    k.remove(&rest[0]).await.unwrap();
    let fresh = k.products(2).await;
    let (imported, added) = k.at_once(k.import(&fresh[..1]), k.add(&fresh[1])).await;
    let left_out = imported.unwrap().did_not_fit.len() + usize::from(added.is_err());
    assert_eq!((left_out, k.list().await.len()), (1, MAX_WISHES));
    k.done().await;
}

#[tokio::test]
async fn an_import_adds_what_is_missing_in_its_order_and_a_repeat_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let (kept, twice) = (k.family(2).await, k.family(2).await);
    let new = k.products(2).await;
    let other = k.products(1).await.remove(0);
    let unknown = uuid(&pool).await;
    k.plant(&[kept[0].clone(), other.clone()]).await;

    let given = [
        new[0].clone(),
        kept[1].clone(),
        twice[1].clone(),
        unknown.clone(),
        twice[0].clone(),
        "not-an-id".into(),
        new[1].to_uppercase(),
        new[0].clone(),
    ];
    let answer = ImportAnswer {
        did_not_fit: Vec::new(),
        unknown: vec![unknown, "not-an-id".into()],
    };
    assert_eq!(k.import(&given).await.unwrap(), answer);
    let list = k.wishlist.my_list(k.me()).await.unwrap();
    let ids: Vec<&String> = list.items.iter().map(|wish| &wish.product_id).collect();
    assert_eq!(ids, [&new[0], &twice[1], &new[1], &other, &kept[0]]);

    assert_eq!(k.import(&given).await.unwrap(), answer);
    assert_eq!(k.wishlist.my_list(k.me()).await.unwrap(), list);
    assert_eq!(k.import(&[]).await.unwrap(), all_fit());
    k.done().await;
}

#[tokio::test]
async fn an_import_above_the_cap_says_what_did_not_fit_and_removes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let there = k.products(MAX_WISHES - 1).await;
    k.plant(&there).await;
    let (fits, late) = (k.family(2).await, k.family(2).await);
    let last = k.products(1).await.remove(0);
    let given = [
        fits[0].clone(),
        late[0].clone(),
        there[0].clone(),
        fits[1].clone(),
        last.clone(),
        late[1].clone(),
    ];
    let left = [late[0].clone(), last, late[1].clone()];
    for _ in 0..2 {
        assert_eq!(k.import(&given).await.unwrap().did_not_fit, left);
        let list = k.list().await;
        assert_eq!((list.len(), &list[0]), (MAX_WISHES, &fits[0]));
        assert!(there.iter().all(|id| list.contains(id)));
    }

    let over = vec![fits[0].clone(); MAX_IMPORT_PRODUCTS + 1];
    assert_eq!(status(k.import(&over).await), Status::Invalid);
    k.done().await;
}

/// The list changes after the import read the families: the wish added meanwhile is asked about too.
#[tokio::test]
async fn a_wish_added_during_an_import_still_stands_for_its_family() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let family = k.family(2).await;
    let (answered, release) = k.store.hold_next();
    let meanwhile = async {
        answered.await.unwrap();
        k.add(&family[1]).await.unwrap();
        release.send(()).unwrap();
    };
    let (answer, ()) = tokio::join!(k.import(&family[..1]), meanwhile);
    assert_eq!(answer.unwrap(), all_fit());
    assert_eq!(k.list().await, [family[1].clone()]);
    k.done().await;
}

#[tokio::test]
async fn a_user_deleted_during_an_import_keeps_nothing() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = Kit::new(&pool).await;
    let products = k.products(2).await;
    let (answered, release) = k.store.hold_next();
    let deleted = async {
        answered.await.unwrap();
        let mut conn = pool.acquire().await.unwrap();
        plant_purged_user(&mut conn, &k.user).await.unwrap();
        release.send(()).unwrap();
    };
    let (answer, ()) = tokio::join!(k.import(&products), deleted);
    assert_eq!(status(answer), Status::Forbidden);
    assert_eq!(status(k.add(&products[0]).await), Status::Forbidden);
    k.remove(&products[0]).await.unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM wishes.items")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    drop(k);
    drop_database(&shared, &database, pool).await;
}

/// `NotFound` is the answer of a store too old to know the read.
#[tokio::test]
async fn a_store_that_is_away_or_too_old_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let there = k.products(1).await;
    let new = k.products(1).await;
    k.plant(&there).await;
    for fault in [Status::Unavailable, Status::NotFound, Status::Internal] {
        *k.store.fails.lock().unwrap() = Some(fault);
        assert_eq!(status(k.add(&new[0]).await), Status::Unavailable);
        assert_eq!(status(k.import(&new).await), Status::Unavailable);
        assert_eq!(status(k.remove(&there[0]).await), Status::Unavailable);
    }
    *k.store.fails.lock().unwrap() = None;
    assert_eq!(k.list().await, there);
    k.done().await;
}

#[tokio::test]
async fn a_write_without_an_identity_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let k = Kit::new(&pool).await;
    let product = k.products(1).await.remove(0);
    let nobody = Identity::default;
    let w = &k.wishlist;
    assert_eq!(status(w.add_wish(nobody(), product.clone()).await), Status::Invalid);
    assert_eq!(status(w.remove_wish(nobody(), product.clone()).await), Status::Invalid);
    assert_eq!(status(w.import_wishes(nobody(), vec![product]).await), Status::Invalid);
}
