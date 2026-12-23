use std::collections::BTreeMap;

use opsapi::Status;
use testdb::test_pool;

use super::*;
use crate::sending::Sending;
use crate::test_support::{drop_database, own_database, uuid, wishlist_over, FakeStore};

/// The counts are of the whole database, so each test has its own.
struct Desk {
    shared: sqlx::PgPool,
    database: String,
    pool: sqlx::PgPool,
    store: Arc<FakeStore>,
}

impl Desk {
    async fn open() -> Option<Desk> {
        let shared = test_pool().await?;
        let (database, pool) = own_database(&shared).await;
        let store = Arc::new(FakeStore::default());
        wishlist_over(&pool, store.clone()).await;
        Some(Desk {
            shared,
            database,
            pool,
            store,
        })
    }

    fn admin(&self, shop: Option<&str>, sending: Sending) -> WishesAdmin {
        let mut svc = Service::new(self.pool.clone(), shop.map(|s| s.parse().unwrap()));
        svc.sending = sending;
        let _ = svc.storefront.set(self.store.clone());
        WishesAdmin::new(Arc::new(svc))
    }

    async fn alert(&self, user: &str, product: &str, kind: &str) -> String {
        let price = (kind == "price").then_some(1_000_i64);
        sqlx::query_scalar("SELECT o_id FROM wishes.ask_alert($1, $2, $3, NULL, $4, $5, 50)")
            .bind(user)
            .bind(product)
            .bind(kind)
            .bind(price)
            .bind(price.map(|_| "PLN"))
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn met(&self, alert: &str, why: Option<&str>) {
        sqlx::query("INSERT INTO wishes.alert_mails (alert_id, last_error) VALUES ($1, $2)")
            .bind(alert)
            .bind(why)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn run(&self, sql: &'static str, value: &str) {
        sqlx::query(sql).bind(value).execute(&self.pool).await.unwrap();
    }

    async fn close(self) {
        drop_database(&self.shared, &self.database, self.pool).await;
    }
}

async fn panel(admin: &WishesAdmin, contribution: &str, cursor: Option<String>) -> Result<PanelBody, Error> {
    admin
        .panel(PanelQuery {
            module: MODULE.into(),
            contribution: contribution.into(),
            entity: None,
            search: None,
            cursor,
            before: None,
            queue_state: None,
            range: None,
            params: BTreeMap::new(),
            refs: Vec::new(),
        })
        .await
}

fn tiles(body: &PanelBody) -> Vec<(&str, &str)> {
    match &body.primitive {
        Primitive::KpiTiles(tiles) => tiles
            .iter()
            .map(|t| (t.value.as_str(), t.delta.as_ref().unwrap().value.as_str()))
            .collect(),
        other => panic!("expected tiles, got {other:?}"),
    }
}

fn table_of(body: &PanelBody) -> &DataTable {
    match &body.primitive {
        Primitive::DataTable(table) => table,
        other => panic!("expected a table, got {other:?}"),
    }
}

/// Each row's values, a cell's further values after its own.
fn values(body: &PanelBody) -> Vec<Vec<String>> {
    let of = |cell: &Cell| {
        let more = cell.more.iter().map(|c| format!(" {}", c.value));
        std::iter::once(cell.value.clone()).chain(more).collect::<String>()
    };
    table_of(body)
        .rows
        .iter()
        .map(|r| r.cells.iter().map(of).collect())
        .collect()
}

#[tokio::test]
async fn the_page_counts_alerts_and_mails_and_names_nobody() {
    let Some(d) = Desk::open().await else { return };
    let (lamp, vase) = (uuid(&d.pool).await, uuid(&d.pool).await);
    d.store.sells(&lamp, 1_000, 0);
    let users = ["user-ann", "user-bob", "user-cid", "user-gone"];
    let [ann, bob, cid, gone] = users;
    let waits = d.alert(ann, &lamp, "stock").await;
    d.alert(ann, &lamp, "price").await;
    d.alert(bob, &lamp, "stock").await;
    let fresh = d.alert(bob, &vase, "price").await;
    let mailed = d.alert(cid, &vase, "stock").await;
    let deleted = d.alert(gone, &vase, "stock").await;
    d.met(&waits, Some("the user has no address")).await;
    d.met(&fresh, None).await;
    d.met(&deleted, Some("the user has no address")).await;
    d.run("SELECT wishes.end_alerts(ARRAY[$1], 'mailed')", &mailed).await;
    d.run("SELECT wishes.plant_purged_user($1)", gone).await;
    d.run(
        "INSERT INTO wishes.mail_quota VALUES ($1::boolean, now() - interval '59 minutes', 7)",
        "true",
    )
    .await;

    let sending = Sending { on: true, per_hour: 30 };
    let admin = d.admin(Some("https://shop.example/"), sending);
    let counted = panel(&admin, TILES, None).await.unwrap();
    assert_eq!(
        tiles(&counted),
        [("2", "met alerts"), ("7", "of at most 30 an hour"), ("1", "in total")]
    );
    let waiting = panel(&admin, WAITING, None).await.unwrap();
    assert_eq!(
        values(&waiting),
        [["the user has no address", "1"], ["waits for its turn", "1"]]
    );
    let products = panel(&admin, PRODUCTS, None).await.unwrap();
    assert_eq!(
        values(&products),
        [
            [format!("A product {lamp}"), "2".into(), "1".into()],
            [vase.clone(), "0".into(), "1".into()]
        ]
    );
    assert_eq!(table_of(&products).page.total, Some(2));

    let mut said = String::new();
    for body in [counted, waiting, products, panel(&admin, SETTINGS, None).await.unwrap()] {
        said += &format!("{body:?}");
    }
    for user in users {
        assert!(!said.contains(user), "{user} in {said}");
    }
    assert!(!said.contains("mail.example"), "{said}");

    d.run(
        "UPDATE wishes.mail_quota SET window_started_at = now() - interval '61 minutes' WHERE id = $1::boolean",
        "true",
    )
    .await;
    let later = panel(&admin, TILES, None).await.unwrap();
    assert_eq!(tiles(&later)[1].0, "0", "an hour that is over is not counted");
    d.close().await;
}

#[tokio::test]
async fn the_products_are_paged_the_most_waited_for_first_and_a_silent_store_costs_only_the_names() {
    let Some(d) = Desk::open().await else { return };
    let admin = d.admin(None, Sending::default());
    let nothing = panel(&admin, PRODUCTS, None).await.unwrap();
    assert!(matches!(nothing.primitive, Primitive::Empty { .. }), "{nothing:?}");
    let mut products = Vec::new();
    for _ in 0..PAGE_SIZE + 2 {
        products.push(uuid(&d.pool).await);
    }
    products.sort();
    for product in &products {
        d.store.sells(product, 1_000, 0);
        d.alert("user-ann", product, "stock").await;
    }
    let most = products.pop().unwrap();
    d.alert("user-bob", &most, "stock").await;
    products.insert(0, most);
    *d.store.fails.lock().unwrap() = Some(Status::Unavailable);

    let first = panel(&admin, PRODUCTS, None).await.unwrap();
    let cursor = table_of(&first).page.next_cursor.clone().expect("a second page");
    let second = panel(&admin, PRODUCTS, Some(cursor)).await.unwrap();
    assert_eq!(table_of(&second).page.next_cursor, None);
    let ids: Vec<String> = [values(&first), values(&second)]
        .concat()
        .into_iter()
        .map(|mut row| row.swap_remove(0))
        .collect();
    assert_eq!(ids, products);

    let e = panel(&admin, PRODUCTS, Some("nonsense".into())).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    d.close().await;
}

#[tokio::test]
async fn the_waiting_alerts_say_why_no_mail_goes_out_now() {
    let Some(d) = Desk::open().await else { return };
    let lamp = uuid(&d.pool).await;
    d.store.sells(&lamp, 1_000, 0);
    let fresh = d.alert("user-ann", &lamp, "stock").await;
    let tried = d.alert("user-bob", &lamp, "stock").await;
    d.met(&fresh, None).await;
    d.met(&tried, Some("the user has no address")).await;
    let waiting = async |shop, sending| {
        let body = panel(&d.admin(shop, sending), WAITING, None).await.unwrap();
        let reasons: Vec<String> = values(&body).into_iter().map(|mut row| row.swap_remove(0)).collect();
        (reasons, body.foot)
    };
    let held = |why: &str| {
        (
            vec![why.to_string(), "the user has no address".to_string()],
            Some(format!("This process sends no alert mail now: {why}.")),
        )
    };
    let shop = Some("https://shop.example/");
    let sending = Sending { on: true, per_hour: 7 };
    let off = Sending { on: false, ..sending };

    d.run(
        "INSERT INTO wishes.mail_quota VALUES ($1::boolean, now() - interval '59 minutes', 6)",
        "true",
    )
    .await;
    let (reasons, foot) = waiting(shop, sending).await;
    assert_eq!(reasons, ["the user has no address", "waits for its turn"]);
    assert_eq!(foot, None);
    let sorted = |(mut reasons, foot): (Vec<String>, Option<String>)| {
        reasons.sort_by_key(|r| r == "the user has no address");
        (reasons, foot)
    };
    assert_eq!(sorted(waiting(shop, off).await), held("the mails are off"));
    assert_eq!(
        sorted(waiting(None, sending).await),
        held("the shop's address is not set")
    );

    d.run("UPDATE wishes.mail_quota SET mails = 7 WHERE id = $1::boolean", "true")
        .await;
    assert_eq!(
        sorted(waiting(shop, sending).await),
        held("the hourly limit is used up")
    );
    d.close().await;
}

#[tokio::test]
async fn the_settings_say_what_this_process_was_started_with() {
    let Some(d) = Desk::open().await else { return };
    let state = async |shop, sending| {
        let body = panel(&d.admin(shop, sending), SETTINGS, None).await.unwrap();
        match body.primitive {
            Primitive::PropertyList(list) => list.items.into_iter().map(|(_, cell)| cell.value).collect::<Vec<_>>(),
            other => panic!("expected a property list, got {other:?}"),
        }
    };
    assert_eq!(
        state(Some("https://shop.example/"), Sending::default()).await,
        ["On", "Set"]
    );
    let off = Sending {
        on: false,
        ..Sending::default()
    };
    assert_eq!(state(None, off).await, ["Off", "Not set"]);
    let foot = panel(&d.admin(None, off), SETTINGS, None).await.unwrap().foot.unwrap();
    assert!(foot.contains("of the process that answered"), "{foot}");
    let quiet = panel(&d.admin(None, off), WAITING, None).await.unwrap();
    assert!(matches!(quiet.primitive, Primitive::Empty { .. }), "{quiet:?}");
    d.close().await;
}
