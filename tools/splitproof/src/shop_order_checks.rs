//! [SHOP4]-[SHOP8] and [SHOPA]: what follows order A's sales order in the shop loop of
//! `shop_checks`, which sets up the buyers and products and lends its transport helpers.

use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::apikeys_admin_checks::open;
use crate::shop_checks::{
    admin_post, call, checkout, pay_session, poll_count, poll_order, post_webhook, set_address, sign, sync_now,
    webhook_body, Buyer, Order, Shop, WAIT,
};
use crate::{poll_swept, Ctx, Proof};

const SHIPPING_PAGE: &str = "/admin/p/shipping/shipping";

/// The checks after order A's sales order: each records its own verdict, so one red does not hide
/// the next; only a harness error (transport past [`WAIT`], a refused checkout) ends the pass.
pub(super) async fn later_checks(ctx: &Ctx, pool: &PgPool, shop: &Shop, p: &mut Proof) -> Result<()> {
    out_of_stock(ctx, pool, shop, p).await?;
    shipped(ctx, pool, shop, p).await?;
    delivered_by_admin(ctx, shop, p).await?;
    admin_pages(shop, p).await;
    let order_c = refunded(ctx, pool, shop, p).await?;
    user_deleted(ctx, pool, shop, &order_c, p).await
}

/// Opens the fake checkout for `order`, marks the session paid and POSTs the signed `paid` webhook;
/// returns the session id and the webhook's status.
async fn pay_by_webhook(ctx: &Ctx, pool: &PgPool, shop: &Shop, buyer: &Buyer, order: &Order) -> Result<(String, u16)> {
    let sid = pay_session(ctx, pool, shop, buyer, &order.id).await?;
    let body = webhook_body("paid", &sid, order, false);
    let status = post_webhook(ctx, shop, &body, &sign(&shop.secret, &body)).await?;
    Ok((sid, status))
}

/// The buyer's shipment for `order` from `POST /shipping/shipments/list`, polled until its
/// `status` is `want` or [`WAIT`] passes; returns the last view read.
async fn poll_shipment(ctx: &Ctx, shop: &Shop, buyer: &Buyer, order: &str, want: &str) -> Result<Option<Value>> {
    let url = format!("{}/shipping/shipments/list", shop.g);
    let deadline = Instant::now() + WAIT;
    loop {
        let mut cursor = String::new();
        let found = loop {
            let body = json!({"cursor": cursor, "limit": 100});
            let (code, page) = call(ctx, Method::POST, &url, Some(&buyer.token), Some(&body)).await?;
            if code != 200 {
                bail!("shipments/list answered {code}: {page}");
            }
            let items = page.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            let found = items
                .into_iter()
                .find(|item| item.get("order_id").and_then(Value::as_str) == Some(order));
            match page.get("next_cursor").and_then(Value::as_str) {
                Some(next) if found.is_none() && !next.is_empty() => cursor = next.to_string(),
                _ => break found,
            }
        };
        let status = found.as_ref().and_then(|s| s.get("status")).and_then(Value::as_str);
        if status == Some(want) || Instant::now() >= deadline {
            return Ok(found);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// How many of the buyer's notifications are of `kind` (the list's own `kind` filter).
async fn notices(ctx: &Ctx, shop: &Shop, buyer: &Buyer, kind: &str) -> Result<usize> {
    let url = format!("{}/notifications/list", shop.g);
    let body = json!({"cursor": "", "limit": 100, "unread_only": 0, "repository": "", "kind": kind});
    let (code, page) = call(ctx, Method::POST, &url, Some(&buyer.token), Some(&body)).await?;
    if code != 200 {
        bail!("notifications/list answered {code}: {page}");
    }
    Ok(page
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|n| n.get("kind").and_then(Value::as_str) == Some(kind))
                .count()
        })
        .unwrap_or(0))
}

/// Polls [`notices`] until at least one of `kind` shows, then waits out a redelivery and reads
/// again, so a duplicate notice has time to land and be counted.
async fn settled_notices(ctx: &Ctx, shop: &Shop, buyer: &Buyer, kind: &str) -> Result<usize> {
    let deadline = Instant::now() + WAIT;
    while notices(ctx, shop, buyer, kind).await? == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    notices(ctx, shop, buyer, kind).await
}

fn str_at<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(Value::as_str).unwrap_or_default()
}

/// [SHOP4] order B (buyer1, P2, no address): its ERP job waits for the address, so it holds P2's
/// unit as a committed line; the ERP drains P2 to 0 and the store flags the paid order short.
async fn out_of_stock(ctx: &Ctx, pool: &PgPool, shop: &Shop, p: &mut Proof) -> Result<()> {
    let buyer = &shop.buyer1;
    let order = checkout(ctx, shop, buyer, &shop.p2, &format!("b-{}", shop.nonce)).await?;
    let (_, paid_status) = pay_by_webhook(ctx, pool, shop, buyer, &order).await?;
    let paid = poll_order(ctx, shop, buyer, &order.id, "paid").await?;
    sqlx::query("UPDATE erp.fake_products SET level = 0 WHERE external_ref = $1")
        .bind(&shop.p2.external_ref)
        .execute(pool)
        .await
        .context("drain P2 in the fake ERP")?;
    sync_now(&shop.admin, &shop.g).await?;
    let deadline = Instant::now() + WAIT;
    let view = loop {
        let (_, view) = call(
            ctx,
            Method::GET,
            &format!("{}/store/orders/{}", shop.g, order.id),
            Some(&buyer.token),
            None,
        )
        .await?;
        let flagged = view.get("attention").and_then(Value::as_array).is_some_and(|a| {
            a.iter()
                .any(|e| e.get("reason").and_then(Value::as_str) == Some("out_of_stock"))
        });
        if flagged || Instant::now() >= deadline {
            break view;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let flagged = view.get("attention").and_then(Value::as_array).is_some_and(|a| {
        a.iter()
            .any(|e| e.get("reason").and_then(Value::as_str) == Some("out_of_stock"))
    });
    let job: Option<String> = sqlx::query_scalar("SELECT state FROM erp.order_jobs WHERE order_id = $1")
        .bind(&order.id)
        .fetch_optional(pool)
        .await?;
    let state = str_at(&view, "/state");
    p.check(
        "[SHOP4] a paid order whose product the ERP drains to 0 stays paid and is flagged out_of_stock; its ERP job waits for the address",
        paid_status == 200
            && str_at(&paid, "/state") == "paid"
            && state == "paid"
            && flagged
            && job.as_deref() == Some("pending"),
        format!(
            "webhook={paid_status} state={state} attention={} erp.order_jobs.state={job:?}",
            view.get("attention").cloned().unwrap_or(Value::Null)
        ),
    );
    Ok(())
}

/// [SHOP5] the fake ERP's warehouse completes A's picking: the next sync reports it shipped and
/// shipping shows the tracking and notifies the buyer exactly once.
async fn shipped(ctx: &Ctx, pool: &PgPool, shop: &Shop, p: &mut Proof) -> Result<()> {
    let buyer = &shop.buyer1;
    let a = shop.order_a.id.as_str();
    let tracking = format!("SPT-{}", shop.nonce);
    let picked = sqlx::query(
        "UPDATE erp.fake_sales_orders SET picking_done = true, tracking = $2 WHERE reference = $1 AND state = 'sale'",
    )
    .bind(a)
    .bind(&tracking)
    .execute(pool)
    .await
    .context("complete A's picking in the fake ERP")?
    .rows_affected();
    sync_now(&shop.admin, &shop.g).await?;
    let shipment = poll_shipment(ctx, shop, buyer, a, "shipped").await?;
    let status = shipment.as_ref().map(|s| str_at(s, "/status")).unwrap_or_default();
    let got_tracking = shipment.as_ref().map(|s| str_at(s, "/tracking")).unwrap_or_default();
    let notes = settled_notices(ctx, shop, buyer, "shipping.shipped").await?;
    p.check(
        "[SHOP5] the ERP's completed picking ships order A with its tracking and one shipping.shipped notice",
        picked == 1 && status == "shipped" && got_tracking == tracking && notes == 1,
        format!(
            "picked rows={picked} shipment status={status} tracking={got_tracking:?} (want {tracking:?}) shipping.shipped notices={notes}"
        ),
    );
    Ok(())
}

/// Marks order A delivered as the admin's browser does on the shipping page: opens the row's
/// `mark-delivered` confirm through gateway-svc (admin-svc prepares it over shipping-svc) and posts
/// it. Answers (status, toast). Not retried on a 5xx: the action is not idempotent.
async fn mark_delivered_by_portal(shop: &Shop) -> Result<(u16, String)> {
    let modal = format!("/admin/_action/shipping/mark-delivered?item={}", shop.order_a.id);
    let confirm = open(&shop.admin, &shop.g, &modal).await?;
    let fields = [
        ("_csrf", confirm.csrf.as_str()),
        ("_form", confirm.form_id.as_str()),
        ("_return", SHIPPING_PAGE),
    ];
    admin_post(&shop.admin, &shop.g, "shipping", "mark-delivered", &fields, false).await
}

/// [SHOP6] the admin marks A delivered on the shipping admin page through gateway-svc → admin-svc
/// → shipping-svc: the shipment is delivered, store fulfils the order and the buyer gets one
/// shipping.delivered notice.
async fn delivered_by_admin(ctx: &Ctx, shop: &Shop, p: &mut Proof) -> Result<()> {
    const NAME: &str =
        "[SHOP6] the admin's mark-delivered on the shipping admin page through gateway-svc delivers A, fulfils the order, one notice";
    let buyer = &shop.buyer1;
    let a = shop.order_a.id.as_str();
    let (code, said) = match mark_delivered_by_portal(shop).await {
        Ok(answer) => answer,
        Err(e) => {
            p.check(NAME, false, format!("{e:#}"));
            return Ok(());
        }
    };
    let shipment = poll_shipment(ctx, shop, buyer, a, "delivered").await?;
    let status = shipment.as_ref().map(|s| str_at(s, "/status")).unwrap_or_default();
    let order = poll_order(ctx, shop, buyer, a, "fulfilled").await?;
    let state = str_at(&order, "/state");
    let notes = settled_notices(ctx, shop, buyer, "shipping.delivered").await?;
    p.check(
        NAME,
        code == 303 && status == "delivered" && state == "fulfilled" && notes == 1,
        format!("mark-delivered answered {code} toast={said:?} shipment={status} order={state} shipping.delivered notices={notes}"),
    );
    Ok(())
}

/// [SHOPA] the store, shipping and erp admin pages through gateway-svc with the admin's session.
async fn admin_pages(shop: &Shop, p: &mut Proof) {
    let mut seen = Vec::new();
    for path in [
        "/admin/p/store/orders",
        "/admin/p/shipping/shipping",
        "/admin/p/erp/erp",
    ] {
        let url = format!("{}{path}", shop.g);
        let deadline = Instant::now() + WAIT;
        let code = loop {
            match shop.admin.get(&url).send().await {
                Ok(resp) if resp.status().as_u16() < 500 || Instant::now() >= deadline => break resp.status().as_u16(),
                Err(_) if Instant::now() >= deadline => break 0,
                _ => tokio::time::sleep(Duration::from_millis(300)).await,
            }
        };
        seen.push((path, code));
    }
    p.check(
        "[SHOPA] the store, shipping and erp admin pages answer 200 through gateway-svc",
        seen.iter().all(|(_, code)| *code == 200),
        format!("{seen:?}"),
    );
}

/// [SHOP7] order C (buyer2, P1, with an address) paid and confirmed in the ERP, then refunded by
/// the provider: store refunds it, erp cancels the sales order, shipping cancels the shipment.
async fn refunded(ctx: &Ctx, pool: &PgPool, shop: &Shop, p: &mut Proof) -> Result<Order> {
    let buyer = &shop.buyer2;
    let order = checkout(ctx, shop, buyer, &shop.p1, &format!("c-{}", shop.nonce)).await?;
    set_address(ctx, shop, buyer, &order.id).await?;
    let (sid, paid_status) = pay_by_webhook(ctx, pool, shop, buyer, &order).await?;
    let paid = poll_order(ctx, shop, buyer, &order.id, "paid").await?;
    let sale = poll_count(
        pool,
        "SELECT count(*) FROM erp.fake_sales_orders WHERE reference = $1 AND state = 'sale'",
        &order.id,
        1,
    )
    .await?;
    sqlx::query("UPDATE store.fake_sessions SET state = 'refunded' WHERE id = $1")
        .bind(&sid)
        .execute(pool)
        .await?;
    let body = webhook_body("refunded", &sid, &order, true);
    let refund_status = post_webhook(ctx, shop, &body, &sign(&shop.secret, &body)).await?;
    let view = poll_order(ctx, shop, buyer, &order.id, "refunded").await?;
    let state = str_at(&view, "/state");
    let cancel = poll_count(
        pool,
        "SELECT count(*) FROM erp.fake_sales_orders WHERE reference = $1 AND state = 'cancel'",
        &order.id,
        1,
    )
    .await?;
    let shipment = poll_shipment(ctx, shop, buyer, &order.id, "cancelled").await?;
    let status = shipment.as_ref().map(|s| str_at(s, "/status")).unwrap_or_default();
    p.check(
        "[SHOP7] the provider's refunded webhook refunds C, erp cancels its sales order, shipping cancels its shipment",
        paid_status == 200
            && str_at(&paid, "/state") == "paid"
            && sale == 1
            && refund_status == 200
            && state == "refunded"
            && cancel == 1
            && status == "cancelled",
        format!(
            "paid webhook={paid_status} sale rows={sale} refunded webhook={refund_status} order={state} \
             cancel rows={cancel} shipment={status}"
        ),
    );
    Ok(order)
}

/// [SHOP8] buyer2 deletes the account: shipping's user.deleted sweep removes C's address and
/// keeps the shipment's status row.
async fn user_deleted(ctx: &Ctx, pool: &PgPool, shop: &Shop, order_c: &Order, p: &mut Proof) -> Result<()> {
    const ADDRESSES: &str = "SELECT count(*) FROM shipping.addresses WHERE order_id = $1";
    let buyer = &shop.buyer2;
    let before: i64 = sqlx::query_scalar(ADDRESSES).bind(&order_c.id).fetch_one(pool).await?;
    let (begin_code, begin) = call(
        ctx,
        Method::POST,
        &format!("{}/accounts/delete/begin", shop.g),
        Some(&buyer.token),
        None,
    )
    .await?;
    let ticket = str_at(&begin, "/ticket").to_string();
    let (delete_code, _) = call(
        ctx,
        Method::POST,
        &format!("{}/accounts/delete", shop.g),
        Some(&buyer.token),
        Some(&json!({ "ticket": ticket })),
    )
    .await?;
    let swept = poll_swept(pool, ADDRESSES, &order_c.id, 0).await;
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM shipping.shipments WHERE user_id = $1 AND order_id = $2")
        .bind(&buyer.id)
        .bind(&order_c.id)
        .fetch_one(pool)
        .await?;
    p.check(
        "[SHOP8] user.deleted sweeps the buyer's delivery address and keeps the shipment row",
        before == 1 && begin_code == 200 && delete_code == 200 && swept && kept == 1,
        format!(
            "addresses before={before} begin={begin_code} delete={delete_code} swept={swept} shipments kept={kept}"
        ),
    );
    Ok(())
}
