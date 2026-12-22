//! [SU1]-[SU4]: a shop customer's account on the split fleet, as the page runs it: the session routes
//! of accounts-svc through gateway-svc's `/accounts/session` passthrough, then the operations of
//! accounts-svc and shipping-svc with the storefront key.
//!
//! The routes exist because the proof fleet sets `ACCOUNTS_SHOP_*` on accounts-svc. The cookie is
//! carried by hand, so each request states exactly what the browser holds. The pass is a client of
//! its own (`X-Forwarded-For`) to the per-IP sign-in limiter, so no bucket another check drew from
//! can refuse it.

use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use processctl::PROOF_SHOP_ORIGIN;
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::apikeys_admin_checks::patient;
use crate::shop_checks::{call_as, WAIT};
use crate::shop_storefront_checks::STOREFRONT_KEY;
use crate::{pass_nonce, poll_swept, Ctx, Proof, USER_PASSWORD};

/// The `X-Forwarded-For` client of the pass, from TEST-NET-3 and used by no other check.
const CLIENT: &str = "203.0.113.84";
const REFRESH_COOKIE: &str = "swarog_shop_refresh";
/// The header the routes ask for beside the `Origin` (`modules/accounts/src/web/shop.rs`).
const MARKER_HEADER: &str = "x-swarog-session";

/// A session route's answer.
struct Answer {
    code: u16,
    /// The body as sent: what a script on the page can read.
    text: String,
    body: Value,
    /// The `Set-Cookie` of the refresh token: its value and its attributes.
    cookie: Option<(String, Vec<String>)>,
}

impl Answer {
    /// The refresh token when the cookie holds one no script and no other site can use.
    fn guarded_token(&self) -> Option<&str> {
        let (value, attributes) = self.cookie.as_ref()?;
        let guarded = ["HttpOnly", "SameSite=Strict", "Path=/accounts/session"]
            .iter()
            .all(|want| attributes.iter().any(|a| a == want));
        (guarded && !value.is_empty() && !self.text.contains(value.as_str())).then_some(value)
    }

    fn field(&self, name: &str) -> &str {
        self.body.get(name).and_then(Value::as_str).unwrap_or_default()
    }
}

/// The signed-in customer: the user, the newest access token and the newest refresh cookie.
struct Customer {
    id: String,
    token: String,
    cookie: String,
}

/// Runs the pass; a fault is ONE failing [SUX].
pub(super) async fn run(ctx: &Ctx, pool: &PgPool, p: &mut Proof) {
    println!("\n[splitproof] === [SU] a shop customer's account through gateway-svc ===");
    if let Err(e) = checks(ctx, pool, p).await {
        p.check("[SUX] the shop account pass ran to completion", false, format!("{e:#}"));
    }
}

async fn checks(ctx: &Ctx, pool: &PgPool, p: &mut Proof) -> Result<()> {
    let g = format!("http://127.0.0.1:{}", ctx.http_port("gateway-svc"));
    let registered = register(ctx, &g, p).await?;
    let customer = refresh(ctx, &g, registered, p).await?;
    save_address(ctx, &g, &customer, p).await?;
    delete_account(ctx, pool, &g, &customer, p).await
}

/// POSTs `body` to a session route as a page on `origin` does, with no API key.
async fn session(ctx: &Ctx, g: &str, route: &str, origin: &str, cookie: Option<&str>, body: &Value) -> Result<Answer> {
    let url = format!("{g}/accounts/session/{route}");
    let resp = patient(|| {
        let mut req = ctx
            .http
            .post(&url)
            .header("Origin", origin)
            .header(MARKER_HEADER, "1")
            .header("X-Forwarded-For", CLIENT)
            .json(body);
        if let Some(cookie) = cookie {
            req = req.header("Cookie", format!("{REFRESH_COOKIE}={cookie}"));
        }
        req
    })
    .await
    .with_context(|| format!("POST {url}"))?;
    let code = resp.status().as_u16();
    let cookie = resp.headers().get_all("set-cookie").iter().find_map(|v| {
        let mut parts = v.to_str().ok()?.split(';').map(str::trim);
        let value = parts.next()?.strip_prefix(REFRESH_COOKIE)?.strip_prefix('=')?;
        Some((value.to_string(), parts.map(str::to_string).collect()))
    });
    let text = resp.text().await.unwrap_or_default();
    let body = serde_json::from_str(&text).unwrap_or(Value::Null);
    Ok(Answer {
        code,
        text,
        body,
        cookie,
    })
}

/// The user `GET /accounts/me` answers for `token` with the storefront key.
async fn me(ctx: &Ctx, g: &str, token: &str) -> Result<(u16, String)> {
    let url = format!("{g}/accounts/me");
    let (code, body) = call_as(ctx, Some(STOREFRONT_KEY), Method::GET, &url, Some(token), None).await?;
    let id = body.get("user_id").and_then(Value::as_str).unwrap_or_default();
    Ok((code, id.to_string()))
}

/// [SU1]
async fn register(ctx: &Ctx, g: &str, p: &mut Proof) -> Result<Customer> {
    let form = json!({
        "email": format!("su-{}@proof.local", pass_nonce("")),
        "password": USER_PASSWORD,
        "display_name": "Shop Customer",
        "language": "en",
    });
    let foreign = session(ctx, g, "register", "http://foreign.localhost", None, &form).await?;
    // The same form afterwards: had the foreign page registered, its email would be taken.
    let answer = session(ctx, g, "register", PROOF_SHOP_ORIGIN, None, &form).await?;
    let customer = Customer {
        id: answer.field("user_id").to_string(),
        token: answer.field("token").to_string(),
        cookie: answer.guarded_token().unwrap_or_default().to_string(),
    };
    let (me_code, me_id) = me(ctx, g, &customer.token).await?;
    p.check(
        "[SU1] registering on the shop's session route answers an access token accounts-svc knows and hides the refresh token in an HttpOnly cookie; a foreign origin gets 403",
        foreign.code == 403
            && foreign.cookie.is_none()
            && answer.code == 200
            && !customer.id.is_empty()
            && !customer.cookie.is_empty()
            && answer.body.get("refresh_token").is_none()
            && me_code == 200
            && me_id == customer.id,
        format!(
            "foreign={} register={} user={:?} cookie attributes={:?} guarded={} me={me_code} {me_id:?}",
            foreign.code,
            answer.code,
            customer.id,
            answer.cookie.as_ref().map(|(_, attributes)| attributes),
            !customer.cookie.is_empty()
        ),
    );
    if customer.id.is_empty() || customer.cookie.is_empty() {
        bail!("the shop registration gave no session, so nothing can follow it");
    }
    Ok(customer)
}

/// [SU2] Answers the customer with the refreshed session.
async fn refresh(ctx: &Ctx, g: &str, registered: Customer, p: &mut Proof) -> Result<Customer> {
    let bare = session(ctx, g, "refresh", PROOF_SHOP_ORIGIN, None, &json!({})).await?;
    let answer = session(
        ctx,
        g,
        "refresh",
        PROOF_SHOP_ORIGIN,
        Some(&registered.cookie),
        &json!({}),
    )
    .await?;
    let customer = Customer {
        id: answer.field("user_id").to_string(),
        token: answer.field("token").to_string(),
        cookie: answer.guarded_token().unwrap_or_default().to_string(),
    };
    let (me_code, me_id) = me(ctx, g, &customer.token).await?;
    p.check(
        "[SU2] the cookie alone refreshes the session: the same user, a working access token and a rotated cookie; without it 401",
        bare.code == 401
            && answer.code == 200
            && customer.id == registered.id
            && !customer.cookie.is_empty()
            && customer.cookie != registered.cookie
            && me_code == 200
            && me_id == registered.id,
        format!(
            "without={} refresh={} user={:?} rotated={} me={me_code} {me_id:?}",
            bare.code,
            answer.code,
            customer.id,
            !customer.cookie.is_empty() && customer.cookie != registered.cookie
        ),
    );
    if customer.id != registered.id || customer.cookie.is_empty() {
        bail!("the shop session was not refreshed, so nothing can follow it");
    }
    Ok(customer)
}

/// [SU3]
async fn save_address(ctx: &Ctx, g: &str, customer: &Customer, p: &mut Proof) -> Result<()> {
    let url = format!("{g}/shipping/addresses");
    let entry = json!({
        "label": "Home",
        "address": {
            "recipient": "Shop Customer", "line1": "Prosta 1", "line2": "", "postal_code": "00-001",
            "city": "Warszawa", "country": "PL", "phone": "",
        },
        "is_default": false,
    });
    let bearer = Some(customer.token.as_str());
    let body = json!({ "entry": entry });
    let (saved_code, saved) = call_as(ctx, Some(STOREFRONT_KEY), Method::POST, &url, bearer, Some(&body)).await?;
    let (code, book) = call_as(ctx, Some(STOREFRONT_KEY), Method::GET, &url, bearer, None).await?;
    p.check(
        "[SU3] an address saved with the storefront key is the one entry of the customer's book, as typed and the default",
        saved_code == 201
            && saved["label"] == entry["label"]
            && saved["address"] == entry["address"]
            && saved["is_default"] == true
            && code == 200
            && book == json!([saved]),
        format!("save={saved_code} {saved}; book={code} {book}"),
    );
    Ok(())
}

/// [SU4] accounts-svc deletes the account and publishes `user.deleted`; shipping-svc's own
/// subscription and sweep empty the book. The book is counted in the database, since the deleted
/// user's token reads nothing.
async fn delete_account(ctx: &Ctx, pool: &PgPool, g: &str, customer: &Customer, p: &mut Proof) -> Result<()> {
    const BOOK: &str = "SELECT count(*) FROM shipping.saved_addresses WHERE user_id = $1";
    let bearer = Some(customer.token.as_str());
    let before: i64 = sqlx::query_scalar(BOOK).bind(&customer.id).fetch_one(pool).await?;
    let begin_url = format!("{g}/accounts/delete/begin");
    let (begin_code, begin) = call_as(ctx, Some(STOREFRONT_KEY), Method::POST, &begin_url, bearer, None).await?;
    let ticket = json!({ "ticket": begin.get("ticket").and_then(Value::as_str).unwrap_or_default() });
    let delete_url = format!("{g}/accounts/delete");
    let (code, receipt) = call_as(
        ctx,
        Some(STOREFRONT_KEY),
        Method::POST,
        &delete_url,
        bearer,
        Some(&ticket),
    )
    .await?;
    let gone = poll_swept(pool, BOOK, &customer.id, 0).await;
    let refresh = session(ctx, g, "refresh", PROOF_SHOP_ORIGIN, Some(&customer.cookie), &json!({})).await?;
    let deadline = Instant::now() + WAIT;
    let read = loop {
        let url = format!("{g}/shipping/addresses");
        let (read, _) = call_as(ctx, Some(STOREFRONT_KEY), Method::GET, &url, bearer, None).await?;
        if read == 401 || Instant::now() >= deadline {
            break read;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    p.check(
        "[SU4] deleting the account with the storefront key empties the address book in shipping-svc and ends the cookie's session and the token",
        before == 1
            && begin_code == 200
            && code == 200
            && receipt["user_id"] == customer.id.as_str()
            && gone
            && refresh.code == 401
            && read == 401,
        format!(
            "addresses before={before} begin={begin_code} delete={code} {receipt} book gone={gone} refresh={} read={read}",
            refresh.code
        ),
    );
    Ok(())
}
