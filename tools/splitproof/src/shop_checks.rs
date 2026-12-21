//! [SHOP0]-[SHOP8] and [SHOPA]: the real-world shop loop on the split fleet, every step driven
//! through gateway-svc or the fake ERP's tables, never through a module's internals.
//!
//! The fake payment provider exists in store-svc only when `STORE_SECRETS_KEK` is set (the proof
//! fleet pins `processctl::PROOF_STORE_SECRETS_KEK`) and a `fake_webhook_secret` is stored. So
//! [SHOP0] sets a fresh secret the way an admin does, through store's `set-secret` panel form on
//! the providers page (gateway-svc → admin-svc → store-svc), which seals it and arms the provider
//! without a restart; the harness then knows the secret and signs the provider's webhooks itself,
//! which is what makes the tampered-signature negative in [SHOP2] a negative by construction: the
//! same body under a wrong key must change nothing. Every ERP sync the pass needs is requested
//! with erp's `sync-now` button through the same admin path, and [SHOP6] marks order A delivered
//! with shipping's confirm modal there too.
//!
//! [SHOP3] stops erp-svc before the order is paid; [SHOP3-PRE] records the precondition that no
//! ERP sales order exists while it is down, and [SHOP3] that exactly one appears once erp-svc is
//! back (the durable plane redelivers `store.order_paid`, the job runs once).
//!
//! Cleanup always puts store-svc and erp-svc back in the fleet, so [SK*] and [LV2] after this pass
//! meet a whole fleet.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context as _, Result};
use reqwest::Method;
use serde_json::{json, Value};
use splitproof::Running;
use sqlx::PgPool;

use crate::apikeys_admin_checks::{fetch, open, patient};
use crate::characters_admin_checks::{cut, text, toast};
use crate::{ensure_no_stale_listener, extract_form_fields, pass_nonce, poll_swept, register_capture, Ctx, Proof};

/// How long a read through the gateway or the database waits for the fleet to reach a state.
pub(super) const WAIT: Duration = Duration::from_secs(60);
/// How long [SHOP3] watches for an ERP sales order while erp-svc is stopped: past several of the
/// job's retry rounds, so a sales order written by anything but erp-svc would show.
const ERP_DOWN_WINDOW: Duration = Duration::from_secs(8);
/// The fake payment provider's name, in the pay request and the webhook route.
pub(super) const FAKE: &str = "fake";
/// The header the fake provider signs its webhooks in (`modules/store/src/fake.rs`).
const SIGNATURE_HEADER: &str = "fake-signature";
/// The client API key every user call through gateway-svc carries.
const API_KEY: &str = "dev-key-client";
const STORE_SVC: &str = "store-svc";
const ERP_SVC: &str = "erp-svc";

/// A registered buyer: the user id and the bearer token.
pub(super) struct Buyer {
    pub(super) id: String,
    pub(super) token: String,
}

/// A fake ERP product the pass seeded and its storefront id once synced.
pub(super) struct Product {
    pub(super) external_ref: String,
    pub(super) id: String,
}

/// An order the pass opened: its id, total and currency (what the signed webhook must carry).
pub(super) struct Order {
    pub(super) id: String,
    pub(super) total: i64,
    pub(super) currency: String,
}

/// What [SHOP0]-[SHOP3] leave for the later checks.
pub(super) struct Shop {
    pub(super) g: String,
    pub(super) nonce: String,
    pub(super) secret: String,
    pub(super) buyer1: Buyer,
    pub(super) buyer2: Buyer,
    /// A cookie jar signed in to the control plane as `proofadmin`, redirects not followed.
    pub(super) admin: reqwest::Client,
    /// Level 10 in the fake ERP; order A (buyer1) and order C (buyer2) buy it.
    pub(super) p1: Product,
    /// Level 1 in the fake ERP; order B (buyer1) buys it and [SHOP4] drains it to 0.
    pub(super) p2: Product,
    /// buyer1's paid order for P1, with an address; erp-svc has its sales order after [SHOP3].
    pub(super) order_a: Order,
}

/// Runs the shop pass on the split fleet, lending the fleet so store-svc and erp-svc can be
/// restarted; both are back in the fleet when this returns. A fault is ONE failing [SHOPX].
pub(super) async fn run(ctx: &Ctx, pool: &PgPool, fleet: &mut Vec<Running>, p: &mut Proof) {
    println!("\n[splitproof] === [SHOP] the real-world shop loop through gateway-svc ===");
    let outcome = checks(ctx, pool, fleet, p).await;
    let restored = restore(ctx, fleet).await;
    if let Err(e) = outcome.and(restored) {
        p.check("[SHOPX] the shop pass ran to completion", false, format!("{e:#}"));
    }
}

async fn checks(ctx: &Ctx, pool: &PgPool, fleet: &mut Vec<Running>, p: &mut Proof) -> Result<()> {
    let mut shop = setup(ctx, pool, p).await?;
    products_appear(ctx, &mut shop, p).await?;
    let (order_a, erp_idx) = webhook_passthrough(ctx, pool, fleet, &shop, p).await?;
    shop.order_a = order_a;
    erp_sales_order_once(ctx, pool, fleet, erp_idx, &shop, p).await?;
    later_checks(ctx, pool, fleet, &shop, p).await
}

// ---------------------------------------------------------------------------------------------
// [SHOP0] setup
// ---------------------------------------------------------------------------------------------

/// Signs in the admin, sets a fresh fake webhook secret through store's admin form (store seals it
/// and arms the fake provider), seeds the fake ERP's two products and requests a sync with erp's
/// admin button, and registers two buyers.
async fn setup(ctx: &Ctx, pool: &PgPool, p: &mut Proof) -> Result<Shop> {
    let g = format!("http://127.0.0.1:{}", ctx.http_port("gateway-svc"));
    let nonce = pass_nonce("shop");
    let secret = format!("whsec_proof_{nonce}");
    let admin = admin_jar(&g).await?;
    let (secret_status, secret_toast) = set_fake_secret(&admin, &g, &secret).await?;
    let secret_set = secret_status == 303 && secret_toast.starts_with("Secret");

    let p1_ref = format!("shop-p1-{nonce}");
    let p2_ref = format!("shop-p2-{nonce}");
    for (external_ref, title, level) in [(&p1_ref, "Proof Mug", 10_i64), (&p2_ref, "Proof Poster", 1)] {
        sqlx::query(
            "INSERT INTO erp.fake_products (external_ref, title, description, price, currency, active, level) \
             VALUES ($1, $2, '', 1250, 'EUR', true, $3)",
        )
        .bind(external_ref)
        .bind(title)
        .bind(level)
        .execute(pool)
        .await
        .with_context(|| format!("seed erp.fake_products {external_ref}"))?;
    }
    sync_now(&admin, &g).await?;

    let (id1, token1) = register_capture(ctx, &g, &format!("shop1-{nonce}@proof.local"), "ShopOne").await?;
    let (id2, token2) = register_capture(ctx, &g, &format!("shop2-{nonce}@proof.local"), "ShopTwo").await?;
    p.check(
        "[SHOP0] the admin sets the fake webhook secret through store's portal form; ERP seeded and synced on request, buyers signed up",
        secret_set,
        format!("set-secret answered {secret_status} toast={secret_toast:?}; P1 {p1_ref} level 10, P2 {p2_ref} level 1"),
    );
    if !secret_set {
        bail!("store's set-secret did not take, so no fake webhook can be verified");
    }
    Ok(Shop {
        g,
        nonce,
        secret,
        buyer1: Buyer { id: id1, token: token1 },
        buyer2: Buyer { id: id2, token: token2 },
        admin,
        p1: Product {
            external_ref: p1_ref,
            id: String::new(),
        },
        p2: Product {
            external_ref: p2_ref,
            id: String::new(),
        },
        order_a: Order {
            id: String::new(),
            total: 0,
            currency: String::new(),
        },
    })
}

/// A cookie jar signed in to the control plane through gateway-svc as the proof admin.
async fn admin_jar(g: &str) -> Result<reqwest::Client> {
    let jar = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let deadline = Instant::now() + WAIT;
    loop {
        let answer = jar
            .post(format!("{g}/admin/login"))
            .form(&[("username", "proofadmin"), ("password", "proofpass")])
            .send()
            .await;
        match answer {
            Ok(resp) if resp.status().as_u16() == 303 => return Ok(jar),
            Ok(resp) if Instant::now() >= deadline => bail!("admin login answered {}", resp.status()),
            Err(e) if Instant::now() >= deadline => return Err(e).context("admin login"),
            _ => tokio::time::sleep(Duration::from_millis(300)).await,
        }
    }
}

/// The page an admin action returns to, and the page whose shell draws the `_csrf` for a button.
const STORE_PROVIDERS: &str = "/admin/p/store/providers";
const ERP_PAGE: &str = "/admin/p/erp/erp";
const SHIPPING_PAGE: &str = "/admin/p/shipping/shipping";

/// GETs `path` through gateway-svc with the admin's session until it is not a 5xx or [`WAIT`]
/// passes: admin-svc's connection to a respawned module is stale until redialed.
async fn admin_get(admin: &reqwest::Client, g: &str, path: &str) -> Result<(u16, String)> {
    let deadline = Instant::now() + WAIT;
    loop {
        let (code, html) = fetch(admin, &format!("{g}{path}")).await?;
        if code < 500 || Instant::now() >= deadline {
            return Ok((code, html));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// POSTs `form` to `/admin/_action/{module}/{action}` as the admin's browser does, then follows the
/// PRG's `Location` and reads the flash toast. With `retry_5xx` (only for an idempotent action) a
/// 5xx is sent again until [`WAIT`]. Answers (status, toast text or the answer's own text).
async fn admin_post(
    admin: &reqwest::Client,
    g: &str,
    module: &str,
    action: &str,
    form: &[(&str, &str)],
    retry_5xx: bool,
) -> Result<(u16, String)> {
    let url = format!("{g}/admin/_action/{module}/{action}");
    let deadline = Instant::now() + WAIT;
    let r = loop {
        let r = patient(|| admin.post(&url).form(form))
            .await
            .with_context(|| format!("POST {url}"))?;
        if !(retry_5xx && r.status().is_server_error()) || Instant::now() >= deadline {
            break r;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    let status = r.status().as_u16();
    let location = r
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let posted = r.text().await.unwrap_or_default();
    let Some(location) = location else {
        return Ok((status, text(&posted)));
    };
    let (landed_code, landed) = fetch(admin, &format!("{g}{location}")).await?;
    if landed_code != 200 {
        return Ok((status, format!("(landing {location} answered {landed_code})")));
    }
    Ok((status, toast(&landed)))
}

/// Sets the fake provider's webhook secret with store's `set-secret` panel form on the providers
/// page, as the admin's browser posts it. Answers (status, toast).
async fn set_fake_secret(admin: &reqwest::Client, g: &str, secret: &str) -> Result<(u16, String)> {
    let deadline = Instant::now() + WAIT;
    let form = loop {
        match open(admin, g, "/admin/_panel/store/providers.fake.secret").await {
            Ok(form) => break form,
            Err(_) if Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(300)).await,
            Err(e) => return Err(e).context("open store's fake secret form"),
        }
    };
    let fields = [
        ("_csrf", form.csrf.as_str()),
        ("_form", form.form_id.as_str()),
        ("_return", STORE_PROVIDERS),
        ("secret", secret),
    ];
    admin_post(admin, g, "store", "set-secret", &fields, true).await
}

/// Requests an ERP sync with erp's `sync-now` button on its page, as the admin's browser clicks
/// it (the `_csrf` the page's shell draws, no form instance); erp-svc's next tick runs the pass.
pub(super) async fn sync_now(admin: &reqwest::Client, g: &str) -> Result<()> {
    let (code, page) = admin_get(admin, g, ERP_PAGE).await?;
    let csrf = extract_form_fields(&page)
        .into_iter()
        .find(|(k, _)| k == "_csrf")
        .map(|(_, v)| v)
        .unwrap_or_default();
    if code != 200 || csrf.is_empty() {
        bail!(
            "the erp page answered {code} with csrf={}: {}",
            !csrf.is_empty(),
            cut(&page)
        );
    }
    let fields = [("_csrf", csrf.as_str()), ("_return", ERP_PAGE)];
    // A 303 alone is not the verdict: the portal drops a repeat click by the same admin within its
    // 5 s window (core/admin's CLICK_REPEAT_WINDOW) with a bare 303 and no toast, without running
    // the action. Only the landing toast erp's sync-now sets proves the request ran, so click again
    // past the window until it shows, bounded by WAIT.
    let deadline = Instant::now() + WAIT;
    loop {
        let (status, said) = admin_post(admin, g, "erp", "sync-now", &fields, true).await?;
        if status == 303 && said.starts_with("Sync requested") {
            return Ok(());
        }
        if Instant::now() + SYNC_REPEAT_GAP >= deadline {
            bail!("erp sync-now never showed its \"Sync requested\" toast; last {status}: {said:?}");
        }
        tokio::time::sleep(SYNC_REPEAT_GAP).await;
    }
}

/// Past the portal's 5 s same-admin click-repeat window, so the next sync-now click runs.
const SYNC_REPEAT_GAP: Duration = Duration::from_millis(5500);

// ---------------------------------------------------------------------------------------------
// Fleet and transport helpers (part 3 reuses these)
// ---------------------------------------------------------------------------------------------

/// Stops the named service (Drop kills and waits) and lets the OS free its ports; returns its
/// fleet index so [`start`] can put it back in place.
pub(super) async fn stop(fleet: &mut Vec<Running>, name: &str) -> Result<usize> {
    let idx = fleet
        .iter()
        .position(|running| running.name == name)
        .with_context(|| format!("{name} missing from fleet"))?;
    fleet.remove(idx);
    tokio::time::sleep(Duration::from_millis(800)).await;
    Ok(idx)
}

/// Respawns the named service from its canonical spec, waits for it to be healthy and inserts it at
/// `idx` (clamped to the fleet's length).
pub(super) async fn start(ctx: &Ctx, fleet: &mut Vec<Running>, name: &str, idx: usize) -> Result<()> {
    let spec = ctx.service(name).clone();
    ensure_no_stale_listener(spec.name, spec.http_port)?;
    let mut running = ctx.spawn(&spec)?;
    ctx.wait_healthy(&spec, &mut running.child).await?;
    fleet.insert(idx.min(fleet.len()), running);
    println!("[splitproof] {name} respawned on :{}", spec.http_port);
    Ok(())
}

/// Puts store-svc and erp-svc back in the fleet when a check left either stopped: every missing
/// service is attempted, so one failed respawn does not leave the other out, and every failure is
/// reported.
async fn restore(ctx: &Ctx, fleet: &mut Vec<Running>) -> Result<()> {
    let mut failed = Vec::new();
    for name in [STORE_SVC, ERP_SVC] {
        if !fleet.iter().any(|running| running.name == name) {
            if let Err(e) = start(ctx, fleet, name, fleet.len()).await {
                failed.push(format!("{name}: {e:#}"));
            }
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        bail!("restoring the fleet failed: {}", failed.join("; "))
    }
}

/// One call through gateway-svc as `bearer` (or anonymous), retrying transport errors, 429 and 5xx
/// until [`WAIT`]: gateway connections to a restarted peer are stale until redialed. Returns the
/// status and the JSON body (a non-JSON body as a JSON string).
pub(super) async fn call(
    ctx: &Ctx,
    method: Method,
    url: &str,
    bearer: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Value)> {
    let deadline = Instant::now() + WAIT;
    loop {
        let mut req = ctx.http.request(method.clone(), url).header("X-Api-Key", API_KEY);
        if let Some(token) = bearer {
            req = req.bearer_auth(token);
        }
        if let Some(body) = body {
            req = req.json(body);
        }
        match req.send().await {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if (code == 429 || code >= 500) && Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
                let text = resp.text().await.unwrap_or_default();
                let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
                return Ok((code, value));
            }
            Err(_) if Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(250)).await,
            Err(e) => return Err(e).with_context(|| format!("{method} {url}")),
        }
    }
}

/// Polls `sql` (one `bigint` from one text bind) until it returns `want` or [`WAIT`] passes;
/// returns the last value read.
pub(super) async fn poll_count(pool: &PgPool, sql: &'static str, bind: &str, want: i64) -> Result<i64> {
    let deadline = Instant::now() + WAIT;
    loop {
        let got: i64 = sqlx::query_scalar(sql).bind(bind).fetch_one(pool).await?;
        if got == want || Instant::now() >= deadline {
            return Ok(got);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// The order's `state` through gateway-svc as its buyer, polled until it is `want` or [`WAIT`]
/// passes; returns the last order body read.
pub(super) async fn poll_order(ctx: &Ctx, shop: &Shop, buyer: &Buyer, order: &str, want: &str) -> Result<Value> {
    let url = format!("{}/store/orders/{order}", shop.g);
    let deadline = Instant::now() + WAIT;
    loop {
        let (_, body) = call(ctx, Method::GET, &url, Some(&buyer.token), None).await?;
        if body.get("state").and_then(Value::as_str) == Some(want) || Instant::now() >= deadline {
            return Ok(body);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// The storefront view of the product with `external_ref`, paging `POST /store/products/list`.
pub(super) async fn find_product(ctx: &Ctx, shop: &Shop, buyer: &Buyer, external_ref: &str) -> Result<Option<Value>> {
    let url = format!("{}/store/products/list", shop.g);
    let mut cursor = String::new();
    loop {
        let body = json!({"cursor": cursor, "limit": 100});
        let (code, page) = call(ctx, Method::POST, &url, Some(&buyer.token), Some(&body)).await?;
        if code != 200 {
            bail!("products/list answered {code}: {page}");
        }
        let items = page.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        if let Some(found) = items
            .into_iter()
            .find(|item| item.pointer("/product/external_ref").and_then(Value::as_str) == Some(external_ref))
        {
            return Ok(Some(found));
        }
        match page.get("next_cursor").and_then(Value::as_str) {
            Some(next) if !next.is_empty() => cursor = next.to_string(),
            _ => return Ok(None),
        }
    }
}

/// Polls the storefront until the product with `external_ref` shows `stock.available == want`;
/// returns the last view read (`None` when it never showed).
pub(super) async fn poll_available(
    ctx: &Ctx,
    shop: &Shop,
    buyer: &Buyer,
    external_ref: &str,
    want: i64,
) -> Result<Option<Value>> {
    let deadline = Instant::now() + WAIT;
    loop {
        let found = find_product(ctx, shop, buyer, external_ref).await?;
        let available = found
            .as_ref()
            .and_then(|view| view.pointer("/stock/available"))
            .and_then(Value::as_i64);
        if available == Some(want) || Instant::now() >= deadline {
            return Ok(found);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Opens a pending order for one unit of `product` as `buyer`; 201 or an error.
pub(super) async fn checkout(ctx: &Ctx, shop: &Shop, buyer: &Buyer, product: &Product, key: &str) -> Result<Order> {
    let body = json!({"lines": [{"product_id": product.id, "quantity": 1}], "idempotency_key": key});
    let url = format!("{}/store/checkout", shop.g);
    let (code, order) = call(ctx, Method::POST, &url, Some(&buyer.token), Some(&body)).await?;
    if code != 201 {
        bail!("checkout of {} answered {code}: {order}", product.external_ref);
    }
    Ok(Order {
        id: order
            .get("id")
            .and_then(Value::as_str)
            .context("checkout: no order id")?
            .to_string(),
        total: order
            .get("total")
            .and_then(Value::as_i64)
            .context("checkout: no total")?,
        currency: order
            .get("currency")
            .and_then(Value::as_str)
            .context("checkout: no currency")?
            .to_string(),
    })
}

/// Sets the order's shipping address as `buyer`; 200 or an error.
pub(super) async fn set_address(ctx: &Ctx, shop: &Shop, buyer: &Buyer, order: &str) -> Result<()> {
    let body = json!({"address": {
        "recipient": "Proof Buyer",
        "line1": "1 Proof Street",
        "line2": "",
        "postal_code": "00-001",
        "city": "Warsaw",
        "country": "PL",
        "phone": "+48100200300",
    }});
    let url = format!("{}/shipping/orders/{order}/address", shop.g);
    let (code, answer) = call(ctx, Method::PUT, &url, Some(&buyer.token), Some(&body)).await?;
    if code != 200 {
        bail!("set address on {order} answered {code}: {answer}");
    }
    Ok(())
}

/// Opens the fake hosted checkout for the order as `buyer` and marks its session paid, as the hosted
/// page's Pay would; returns the session id.
pub(super) async fn pay_session(ctx: &Ctx, pool: &PgPool, shop: &Shop, buyer: &Buyer, order: &str) -> Result<String> {
    let url = format!("{}/store/orders/{order}/pay", shop.g);
    let (code, answer) = call(
        ctx,
        Method::POST,
        &url,
        Some(&buyer.token),
        Some(&json!({"provider": FAKE})),
    )
    .await?;
    if code != 200 {
        bail!("pay {order} answered {code}: {answer}");
    }
    let sid: String = sqlx::query_scalar("SELECT id FROM store.fake_sessions WHERE order_id = $1")
        .bind(order)
        .fetch_one(pool)
        .await
        .context("the fake session for the order")?;
    sqlx::query("UPDATE store.fake_sessions SET state = 'paid' WHERE id = $1")
        .bind(&sid)
        .execute(pool)
        .await?;
    Ok(sid)
}

/// A fake provider webhook body for `order`, written by hand with odd whitespace and key order so
/// the signature is checked over the raw bytes, not a re-serialization.
pub(super) fn webhook_body(kind: &str, sid: &str, order: &Order, reversal: bool) -> String {
    let reversal_ref = if reversal {
        format!("\"fr_{sid}\"")
    } else {
        "null".to_string()
    };
    format!(
        "{{ \"type\":\"{kind}\",  \"event_id\" : \"evt_{kind}_{sid}\",\n \"order_id\":\"{}\", \"amount\": {}, \
         \"payment_ref\":\"fp_{sid}\",\"currency\":\"{}\" , \"reversal_ref\":{reversal_ref} }}",
        order.id, order.total, order.currency
    )
}

/// The `fake-signature` header value over `<t>.<body>` under `secret`, HMAC-SHA256 as store verifies.
pub(super) fn sign(secret: &str, body: &str) -> String {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    let tag = ring::hmac::sign(&key, format!("{at}.{body}").as_bytes());
    let hex: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    format!("t={at},v1={hex}")
}

/// POSTs a signed fake webhook through gateway-svc's passthrough; retries only transport errors and
/// 5xx (a repeat is the provider's own redelivery, which store must absorb). Returns the status.
pub(super) async fn post_webhook(ctx: &Ctx, shop: &Shop, body: &str, signature: &str) -> Result<u16> {
    let url = format!("{}/store/webhooks/{FAKE}", shop.g);
    let deadline = Instant::now() + WAIT;
    loop {
        let answer = ctx
            .http
            .post(&url)
            .header(SIGNATURE_HEADER, signature)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await;
        match answer {
            Ok(resp) if resp.status().as_u16() < 500 || Instant::now() >= deadline => {
                return Ok(resp.status().as_u16())
            }
            Err(e) if Instant::now() >= deadline => return Err(e).context("POST the fake webhook"),
            _ => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// [SHOP1] an ERP product appears in the storefront
// ---------------------------------------------------------------------------------------------

async fn products_appear(ctx: &Ctx, shop: &mut Shop, p: &mut Proof) -> Result<()> {
    let buyer = &shop.buyer1;
    let p1 = poll_available(ctx, shop, buyer, &shop.p1.external_ref, 10).await?;
    let p2 = poll_available(ctx, shop, buyer, &shop.p2.external_ref, 1).await?;
    let source = p1
        .as_ref()
        .and_then(|v| v.pointer("/product/source"))
        .and_then(Value::as_str);
    let available = p1
        .as_ref()
        .and_then(|v| v.pointer("/stock/available"))
        .and_then(Value::as_i64);
    p.check(
        "[SHOP1] a fake ERP product synced by erp-svc shows in the storefront with source erp and its level",
        source == Some("erp") && available == Some(10) && p2.is_some(),
        format!(
            "P1 source={source:?} available={available:?}; P2 shown={}",
            p2.is_some()
        ),
    );
    let id_of = |view: &Option<Value>| {
        view.as_ref()
            .and_then(|v| v.pointer("/product/id"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    shop.p1.id = id_of(&p1).context("P1 never showed in the storefront")?;
    shop.p2.id = id_of(&p2).context("P2 never showed in the storefront")?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// [SHOP2] the provider webhook through gateway-svc's passthrough
// ---------------------------------------------------------------------------------------------

/// Order A: checkout, address, erp-svc stopped, pay, a tampered webhook refused, the good one twice.
/// Returns order A and erp-svc's fleet index; erp-svc is still stopped for [SHOP3]'s window.
async fn webhook_passthrough(
    ctx: &Ctx,
    pool: &PgPool,
    fleet: &mut Vec<Running>,
    shop: &Shop,
    p: &mut Proof,
) -> Result<(Order, usize)> {
    let buyer = &shop.buyer1;
    let order = checkout(ctx, shop, buyer, &shop.p1, &format!("a-{}", shop.nonce)).await?;
    set_address(ctx, shop, buyer, &order.id).await?;
    let erp_idx = stop(fleet, ERP_SVC).await?;
    let sid = pay_session(ctx, pool, shop, buyer, &order.id).await?;
    let body = webhook_body("paid", &sid, &order, false);
    let event_id = format!("evt_paid_{sid}");

    let tampered = sign(&format!("{}-wrong", shop.secret), &body);
    let refused = post_webhook(ctx, shop, &body, &tampered).await?;
    let inbox_after_refused = inbox_rows(pool, &event_id).await?;
    let (_, still) = call(
        ctx,
        Method::GET,
        &format!("{}/store/orders/{}", shop.g, order.id),
        Some(&buyer.token),
        None,
    )
    .await?;
    let state_after_refused = still
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    p.check(
        "[SHOP2-NEG] a webhook signed under the wrong secret is refused 4xx and records nothing",
        (400..500).contains(&refused) && inbox_after_refused == 0 && state_after_refused == "pending",
        format!("status={refused} inbox={inbox_after_refused} state={state_after_refused}"),
    );

    let first = post_webhook(ctx, shop, &body, &sign(&shop.secret, &body)).await?;
    let second = post_webhook(ctx, shop, &body, &sign(&shop.secret, &body)).await?;
    let inbox = inbox_rows(pool, &event_id).await?;
    let paid = poll_order(ctx, shop, buyer, &order.id, "paid").await?;
    let events = poll_count(
        pool,
        "SELECT count(*) FROM asyncevents.events WHERE topic = 'store.order_paid' AND payload->>'order_id' = $1",
        &order.id,
        1,
    )
    .await?;
    let state = paid.get("state").and_then(Value::as_str).unwrap_or_default();
    p.check(
        "[SHOP2] the signed paid webhook through gateway-svc pays the order once, a redelivery changes nothing",
        first == 200 && second == 200 && inbox == 1 && state == "paid" && events == 1,
        format!("statuses={first}/{second} inbox={inbox} state={state} order_paid events={events}"),
    );
    Ok((order, erp_idx))
}

async fn inbox_rows(pool: &PgPool, event_id: &str) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM store.webhook_inbox WHERE provider = 'fake' AND event_id = $1")
            .bind(event_id)
            .fetch_one(pool)
            .await?,
    )
}

// ---------------------------------------------------------------------------------------------
// [SHOP3] the ERP sales order, exactly once, after erp-svc comes back
// ---------------------------------------------------------------------------------------------

/// erp-svc is stopped when this starts (since before order A was paid): no sales order may exist
/// during the window; respawned, exactly one appears; the ERP's next level reaches the storefront.
async fn erp_sales_order_once(
    ctx: &Ctx,
    pool: &PgPool,
    fleet: &mut Vec<Running>,
    erp_idx: usize,
    shop: &Shop,
    p: &mut Proof,
) -> Result<()> {
    const SALES_ORDERS: &str = "SELECT count(*) FROM erp.fake_sales_orders WHERE reference = $1";
    let a = shop.order_a.id.as_str();
    tokio::time::sleep(ERP_DOWN_WINDOW).await;
    let during: i64 = sqlx::query_scalar(SALES_ORDERS).bind(a).fetch_one(pool).await?;
    p.check(
        "[SHOP3-PRE] precondition: while erp-svc is stopped the paid order has no ERP sales order yet",
        during == 0,
        format!("sales orders for {a} during the window: {during}"),
    );

    start(ctx, fleet, ERP_SVC, erp_idx).await?;
    let sale = poll_count(
        pool,
        "SELECT count(*) FROM erp.fake_sales_orders WHERE reference = $1 AND state = 'sale'",
        a,
        1,
    )
    .await?;
    // A second delivery of the same `store.order_paid` would land within a few job ticks.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let all: i64 = sqlx::query_scalar(SALES_ORDERS).bind(a).fetch_one(pool).await?;
    p.check(
        "[SHOP3] erp-svc respawned confirms exactly one ERP sales order for the paid order",
        sale == 1 && all == 1,
        format!("state=sale rows={sale}, all rows={all}"),
    );

    sync_now(&shop.admin, &shop.g).await?;
    let level = poll_count(
        pool,
        "SELECT COALESCE((SELECT level::bigint FROM store.stock_levels WHERE product_id = $1), -1)",
        &shop.p1.id,
        9,
    )
    .await?;
    let committed = poll_count(
        pool,
        "SELECT count(*) FROM store.order_lines WHERE order_id = $1 AND committed",
        a,
        0,
    )
    .await?;
    let view = poll_available(ctx, shop, &shop.buyer1, &shop.p1.external_ref, 9).await?;
    let available = view
        .as_ref()
        .and_then(|v| v.pointer("/stock/available"))
        .and_then(Value::as_i64);
    p.check(
        "[SHOP3-LEVEL] the ERP's level after the sale reaches the store and releases the order's reservation",
        level == 9 && committed == 0 && available == Some(9),
        format!("stock_levels.level={level} committed lines={committed} storefront available={available:?}"),
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// [SHOP4]-[SHOP8] and [SHOPA]
// ---------------------------------------------------------------------------------------------

/// The checks after order A's sales order: each records its own verdict, so one red does not hide
/// the next; only a harness error (transport past [`WAIT`], a refused checkout) ends the pass.
async fn later_checks(ctx: &Ctx, pool: &PgPool, _fleet: &mut Vec<Running>, shop: &Shop, p: &mut Proof) -> Result<()> {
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
