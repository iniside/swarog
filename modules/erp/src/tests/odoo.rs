use std::ffi::OsString;

use sealing::Kek;
use serde_json::json;

use super::sync::{skipped_reason, SYNC_SERIAL};
use super::*;
use crate::config::{odoo_settings, OdooSettings, SECRETS_KEK_ENV};
use crate::odoo::double::{OdooDouble, KEY};
use crate::secrets::{store_secret, ODOO_API_KEY};
use crate::worker::ClaimedJob;

const KEK_A: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const KEK_B: &str = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";

/// The secret tests share the one `erp.secrets` row of the Odoo key.
pub(crate) static SECRETS_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn odoo_env(name: &str) -> Option<OsString> {
    match name {
        "ERP_PROVIDER" => Some("odoo".into()),
        "ERP_ODOO_URL" => Some("http://127.0.0.1:8069".into()),
        "ERP_ODOO_DATABASE" => Some("shop".into()),
        "ERP_OUTBOUND_ALLOWLIST" => Some("127.0.0.1".into()),
        "ERP_SECRETS_KEK" => Some(KEK_A.into()),
        _ => None,
    }
}

fn odoo_env_without_kek(name: &str) -> Option<OsString> {
    match name {
        "ERP_SECRETS_KEK" => None,
        _ => odoo_env(name),
    }
}

fn settings(kek: &str) -> OdooSettings {
    OdooSettings {
        kek: Kek::parse(SECRETS_KEK_ENV, kek).unwrap(),
        ..odoo_settings(odoo_env).unwrap()
    }
}

async fn forget_key(pool: &PgPool) {
    sqlx::query("DELETE FROM erp.secrets WHERE name = $1")
        .bind(ODOO_API_KEY)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_worker_finds_the_odoo_order_by_its_id_and_creates_no_second_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let odoo = OdooDouble::start().await;
    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 7, "name": "S00007", "state": "draft", "currency_id": [1, "PLN"]}]),
    );
    reply_currency(&odoo, 1, "PLN");
    odoo.reply("sale.order", "action_confirm", 200, json!(true));
    let job = retried_job();
    let outcome = k.svc.process_job(&odoo.odoo(), &job).await;
    assert_eq!(outcome, Outcome::Confirmed("7".into()));
    assert_eq!(
        odoo.paths(),
        vec![
            "/json/2/sale.order/search_read",
            "/json/2/res.currency/search_read",
            "/json/2/sale.order/action_confirm"
        ]
    );
    assert_eq!(
        odoo.seen()[0].body["domain"],
        json!([["client_order_ref", "=", job.order_id]])
    );
}

fn retried_job() -> ClaimedJob {
    ClaimedJob {
        order_id: uuid(),
        user_id: uuid(),
        currency: "PLN".into(),
        total: 4_500,
        lines: Some(r#"[{"external_ref":"FURN_0001","quantity":1,"unit_price":4500}]"#.into()),
        delivery: None,
        company_id: None,
        extras: Vec::new(),
        refunded: false,
        attempts: 2,
        generation: 2,
    }
}

fn reply_currency(odoo: &OdooDouble, id: i64, name: &str) {
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": id, "name": name, "decimal_places": 2}]),
    );
}

#[tokio::test]
async fn an_odoo_product_without_a_price_is_skipped_while_the_rest_syncs() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let [priced, free, missing, text] = [(); 4].map(|()| unique_ref());
    let row = |id: i64, code: &str, price: Option<serde_json::Value>| {
        let mut row = json!({"id": id, "default_code": code, "name": "Shirt", "free_qty": id, "virtual_available": id,
                             "currency_id": [1, "PLN"], "sale_ok": true});
        if let Some(price) = price {
            row["lst_price"] = price;
        }
        row
    };
    let odoo = OdooDouble::start().await;
    let adapter = odoo.odoo();
    let mut passes = Vec::new();
    for (missing_price, text_price) in [(Some(json!(30.0)), Some(json!(40.0))), (None, Some(json!("40.0")))] {
        odoo.reply(
            "product.product",
            "search_read",
            200,
            json!([
                row(1, &priced, Some(json!(12.5))),
                row(2, &free, Some(json!(0.0))),
                row(3, &missing, missing_price),
                row(4, &text, text_price),
            ]),
        );
        reply_currency(&odoo, 1, "PLN");
        passes.push(adapter.list_products().await.unwrap());
    }

    k.sync_passes(&[&passes[0], &passes[1]]).await;

    let sent = |r: &str| {
        let store = k.store.0.lock().unwrap();
        (
            store.products[r].offer.price,
            store.retired.iter().any(|gone| gone == r),
        )
    };
    assert_eq!(sent(&priced), (1_250, false));
    assert_eq!(sent(&free), (0, false), "a real zero is a price");
    assert_eq!(k.store.level(&priced).map(|(level, _)| level), Some(1));
    assert_eq!(k.store.level(&free).map(|(level, _)| level), Some(2));
    // The second pass leaves what the first one stored: not zero, not retired.
    for (r, price) in [(&missing, 3_000), (&text, 4_000)] {
        assert_eq!(sent(r), (price, false), "{r}");
        let reason = skipped_reason(&pool, r).await.expect("recorded as skipped");
        assert!(reason.contains("no price"), "{reason}");
    }
    assert_eq!(skipped_reason(&pool, &priced).await, None);
    assert_eq!(skipped_reason(&pool, &free).await, None);
}

/// The draft a create left behind when its currency read-back never answered.
#[tokio::test]
async fn the_worker_cancels_a_found_odoo_draft_in_another_currency_and_never_confirms_it() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    for (cancel_status, fate) in [
        (200, "and was cancelled"),
        (503, "could not be cancelled; cancel it in the ERP"),
    ] {
        let odoo = OdooDouble::start().await;
        odoo.reply(
            "sale.order",
            "search_read",
            200,
            json!([{"id": 7, "name": "S00007", "state": "draft", "currency_id": [2, "USD"]}]),
        );
        reply_currency(&odoo, 2, "USD");
        odoo.reply("sale.order", "action_cancel", cancel_status, json!(true));
        let outcome = k.svc.process_job(&odoo.odoo(), &retried_job()).await;
        assert!(
            matches!(&outcome, Outcome::Park(m) if m.contains("sales order 7 was not created in PLN") && m.contains(fate)),
            "{outcome:?}"
        );
        let paths = odoo.paths();
        assert!(
            paths.contains(&"/json/2/sale.order/action_cancel".to_owned()),
            "{paths:?}"
        );
        assert!(
            !paths.contains(&"/json/2/sale.order/action_confirm".to_owned()),
            "{paths:?}"
        );
        let cancel = odoo
            .seen()
            .into_iter()
            .find(|r| r.path == "/json/2/sale.order/action_cancel")
            .unwrap();
        assert_eq!(cancel.body["ids"], json!([7]));
    }
}

#[tokio::test]
async fn odoo_boots_only_with_the_kek_and_a_stored_key_that_opens_under_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SECRETS_SERIAL.lock().await;
    let _k = kit(&pool).await;

    let err = odoo_settings(odoo_env_without_kek).err().unwrap().to_string();
    assert!(err.contains("ERP_SECRETS_KEK is required"), "{err}");

    forget_key(&pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let m = ErpModule::with_test_env(odoo_env);
    m.register(&ctx).unwrap();
    let err = m.migrate(&ctx).await.unwrap_err().to_string();
    assert!(err.contains("needs the Odoo API key"), "{err}");
    assert!(m.start(&ctx).await.is_err(), "no adapter, no start");

    store_secret(&pool, &settings(KEK_A).kek, ODOO_API_KEY, KEY)
        .await
        .unwrap();
    let err = crate::odoo::connect(&pool, settings(KEK_B))
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("does not open under ERP_SECRETS_KEK"), "{err}");
    assert!(!err.contains(KEY), "{err}");

    let odoo = OdooDouble::start().await;
    odoo.reply("sale.order", "search_read", 200, json!([]));
    let adapter = crate::odoo::connect(
        &pool,
        OdooSettings {
            base: odoo.url(),
            ..settings(KEK_A)
        },
    )
    .await
    .unwrap();
    assert_eq!(adapter.find_sales_order("order-1").await.unwrap(), None);
    assert_eq!(odoo.seen()[0].headers["authorization"], format!("bearer {KEY}"));
    forget_key(&pool).await;
}

/// The fake ERP whose customer anonymize is unreachable.
struct AnonymizeDown;

#[async_trait]
impl ErpAdapter for AnonymizeDown {
    async fn find_sales_order(&self, _: &str) -> Result<Option<SalesOrder>, ErpError> {
        unreachable!()
    }
    async fn create_sales_order(&self, _: &NewSalesOrder) -> Result<String, ErpError> {
        unreachable!()
    }
    async fn confirm_sales_order(&self, _: &str) -> Result<(), ErpError> {
        unreachable!()
    }
    async fn cancel_sales_order(&self, _: &str) -> Result<(), ErpError> {
        unreachable!()
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        unreachable!()
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        unreachable!()
    }
    async fn anonymize_customer(&self, _: &str) -> Result<(), ErpError> {
        Err(ErpError::Unavailable("the ERP is down".into()))
    }
}

pub(super) async fn anonymized(pool: &PgPool, user: &str) -> bool {
    sqlx::query_scalar("SELECT anonymized_at IS NOT NULL FROM erp.purged_users WHERE user_id = $1")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_deleted_users_erp_customer_is_anonymized_once_and_a_failure_backs_off() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let k = kit(&pool).await;
    let (order, user) = (uuid(), uuid());
    k.fake
        .create_sales_order(&NewSalesOrder {
            reference: order.clone(),
            customer: user.clone(),
            address: address(),
            email: Some("jan@x.io".into()),
            currency: "PLN".into(),
            lines: Vec::new(),
            company: None,
        })
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    projection::plant_purged_user(&mut conn, &user).await.unwrap();
    drop(conn);

    k.svc.drain_anonymize(10_000).await.unwrap();
    assert!(anonymized(&pool, &user).await);
    let (recipient, email): (String, Option<String>) = sqlx::query_as(
        "SELECT address->>'recipient', address->>'email' FROM erp.fake_sales_orders WHERE reference = $1",
    )
    .bind(&order)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((recipient.as_str(), email), (crate::adapter::ANONYMIZED_NAME, None));

    let down = Service::new(pool.clone());
    let _ = down.adapter.set(Arc::new(AnonymizeDown));
    let other = uuid();
    let mut conn = pool.acquire().await.unwrap();
    projection::plant_purged_user(&mut conn, &other).await.unwrap();
    drop(conn);
    down.drain_anonymize(10_000).await.unwrap();
    down.drain_anonymize(10_000).await.unwrap();
    assert!(!anonymized(&pool, &other).await);
    let (attempts, error, later): (i32, Option<String>, bool) = sqlx::query_as(
        "SELECT attempts, last_error, next_attempt_at > now() FROM erp.anonymize_attempts WHERE user_id = $1",
    )
    .bind(&other)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((attempts, error.as_deref(), later), (1, Some("the ERP is down"), true));
}

#[test]
fn anonymize_on_delete_is_off_unless_set_truthy() {
    fn unset(_: &str) -> Option<OsString> {
        None
    }
    fn on(_: &str) -> Option<OsString> {
        Some("TRUE".into())
    }
    fn off(_: &str) -> Option<OsString> {
        Some("0".into())
    }
    fn bad(_: &str) -> Option<OsString> {
        Some("maybe".into())
    }
    assert!(!crate::config::anonymize_on_delete(unset).unwrap());
    assert!(crate::config::anonymize_on_delete(on).unwrap());
    assert!(!crate::config::anonymize_on_delete(off).unwrap());
    assert!(crate::config::anonymize_on_delete(bad).is_err());
}
