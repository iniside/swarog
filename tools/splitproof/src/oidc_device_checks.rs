//! [DG1]-[DG8]: the OAuth device authorization grant (RFC 8628) accounts serves under
//! `/accounts/oidc`, proven through each front door: gateway-svc's passthrough into accounts-svc
//! (`/device_authorization`, `/token`, the approval pages `/device`, `/device/approve` and
//! `/device/deny`, the hosted login) and its own token verifier for `/accounts/me` in the split, the
//! monolith's own router in parity.
//!
//! The pass creates one public client (D) through the portal's Create client action, listing the
//! device grant and `refresh_token`. The device asks as the `X-Forwarded-For` client
//! `DEVICE_CLIENT` with the User-Agent `DEVICE_AGENT`; the browser approves as `BROWSER_CLIENT`, signed
//! in on the hosted form after the signed-out approval page sent it there, its `swarog_session`
//! carried by hand. Every wait a poll would race is pinned in the row instead: `last_polled_at` is
//! set to now before the fast poll and an hour back before an on-time poll, so no check races
//! the wall clock against the poll interval.
//!
//! - [DG1] Create client stores D; `/device_authorization` answers 200 `no-store` with a
//!   `device_code`, an `XXXX-XXXX` `user_code` from the RFC 8628 alphabet, `verification_uri` =
//!   `{issuer}/device`, `verification_uri_complete` naming the code, the default lifetime and the
//!   5 s interval; the row holds the forwarded client IP and the User-Agent.
//! - [DG2] the first poll of a pending code -> 400 `authorization_pending`, the poll stamped at or
//!   after the database's clock read before it
//!   (once-wrong: the status check of the poll, `status_check` in `device_codes.rs`).
//! - [DG3] a second poll of the same code inside its interval -> 400 `slow_down` and the row's
//!   `interval_secs` grows from 5 to 10 (once-wrong: the too-soon update of `classify_device_poll`;
//!   without it the stamp's guard still loses twice and answers `slow_down`, so the interval is
//!   what tells them apart).
//! - [DG4] signed out, `verification_uri_complete` -> 303 to the hosted form with a `return_to` that
//!   keeps the code; the sign-in returns the browser there, and the confirm screen shows D's name,
//!   the code, the device's forwarded IP and its User-Agent "(reported by the device)", the session
//!   lifetime and the session's `csrf_token`.
//! - [DG5] `/device/approve` with a csrf that is not the session's, and with none -> exactly 403 "This
//!   page expired" and the code stays pending (once-wrong: the `ct_eq` of `decide` in `web/device.rs`); with the
//!   confirm screen's csrf -> 200 "is connected" and the row approved for the user.
//! - [DG6] the next on-time poll -> 200 with a Bearer JWT, a refresh token, an id_token and scope
//!   `openid`; `/accounts/me` accepts the bearer as the user, and the row's `family_id` is the token's
//!   `sid`.
//! - [DG7] a second code, denied on its confirm screen -> 200 "Device not connected", the row denied,
//!   and its poll -> 400 `access_denied` (once-wrong: the status check, as [DG2]).
//! - [DG8] [DG6]'s `device_code` polled again -> 400 `invalid_grant` with no token; its family is gone
//!   with one family revocation, the bearer is refused by `/accounts/me` within
//!   `accounts_token_checks::REFUSAL_BOUND` (two `token_state` pull periods, polled, never slept out)
//!   and its refresh token is `invalid_grant` (once-wrong: the replay revoke of `classify_device_poll`).
//! - [DG0] / [DG0m] report only a fault no check records: a transport error, a failed database read,
//!   or a fixture the later checks need (the client, the code pair, the browser session) that a
//!   recorded check already showed missing.
//!
//! Break runs (each a full splitproof run, then reverted; 2026-11-28, step 6; green run
//! splitproof-10724, every [DG] check green in both topologies, 0 new reds; green again on this tree
//! after the review fixes, exit 0 with no new, changed or stale red):
//! - The pending and denied arms dropped from `status_check` (`modules/accounts/src/device_codes.rs`),
//!   run splitproof-23652: DG2, DG7, DG2m and DG7m the only new reds (`error="expired_token"`), the
//!   rest green.
//! - The too-soon update of `classify_device_poll` made `false &&` (`device_codes.rs`), run
//!   splitproof-37744: DG3 and DG3m the only new reds (`error="slow_down"` from the stamp's double
//!   loss, `interval_secs: 15`: the update still ran on each of the two attempts and only its result
//!   was ignored), the rest green.
//! - The `revoke_device_replay` call dropped from `classify_device_poll` (`device_codes.rs`), run
//!   splitproof-59828: DG8 and DG8m the only new reds (`family_rows=1 family_revocations=0`, the
//!   bearer still 200 at the bound, the refresh token rotating), the rest green.
//! - The `ct_eq` csrf check of `decide` made `false &&` (`modules/accounts/src/web/device.rs`), run
//!   splitproof-61272: DG5 and DG5m the only new reds (`forged=200`, the row approved by the forged
//!   post), the rest green.

use std::time::Instant;

use accountsapi::grant_types::{DEVICE_CODE, REFRESH_TOKEN};
use anyhow::{bail, Context, Result};
use reqwest::header::{CACHE_CONTROL, COOKIE, USER_AGENT};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::accounts_browser_checks::{browse, cookie_value, set_cookie, Answer};
use crate::accounts_token_checks::until_refused;
use crate::apikeys_admin_checks::patient;
use crate::characters_admin_checks::cut;
use crate::oidc_code_checks::{count, create_client, jwt_parts, post_form, query, s, sign_in, Auth};
use crate::{accounts_me, extract_form_fields, pass_nonce, post_json, Ctx, Proof, USER_PASSWORD};

const DEVICE_AUTHORIZATION: &str = "/accounts/oidc/device_authorization";
const TOKEN: &str = "/accounts/oidc/token";
const DEVICE: &str = "/accounts/oidc/device";
const APPROVE: &str = "/accounts/oidc/device/approve";
const DENY: &str = "/accounts/oidc/device/deny";
const LOGIN: &str = "/accounts/oidc/login";
const SESSION: &str = "swarog_session";
/// The `X-Forwarded-For` client of the device and of the browser, from TEST-NET-3 and used by
/// no other check, so no sign-in bucket another check drained can refuse the approval pages.
const DEVICE_CLIENT: &str = "203.0.113.81";
const BROWSER_CLIENT: &str = "203.0.113.80";
/// The User-Agent the device reports; no character the page's HTML escaping rewrites.
const DEVICE_AGENT: &str = "SwarogProofConsole 1.0";
/// RFC 8628 section 6.1's user code alphabet (D3).
const USER_CODE_ALPHABET: &str = "BCDFGHJKLMNPQRSTVWXZ";
/// D5's poll interval and D6's slow-down step, in seconds.
const INTERVAL_SECS: i32 = 5;
/// D2's default code lifetime, in seconds.
const DEFAULT_TTL_SECS: i64 = 600;

pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    issuer: &str,
    tag: &str,
) -> Result<()> {
    if let Err(e) = checks(ctx, pool, p, front, admin, issuer, tag).await {
        p.check(
            &format!("[DG0{tag}] OIDC device authorization grant pass completes"),
            false,
            format!("{e:#}"),
        );
    }
    Ok(())
}

async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    issuer: &str,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);

    // [DG1] the client through the portal, then a code pair from /device_authorization.
    let display = format!("Dg device {nonce}");
    let fields = [
        ("grant_types", DEVICE_CODE),
        ("grant_types", REFRESH_TOKEN),
        ("scopes", "openid"),
    ];
    let dc = create_client(admin, front, pool, &display, &fields).await?;
    let Some(d_id) = dc.row.as_ref().map(|r| r.client_id.clone()) else {
        p.check(
            &format!(
                "[DG1{tag}] Create client stores a public device client; /device_authorization answers a code pair"
            ),
            false,
            dc.detail(),
        );
        bail!("fixture: [DG1] created no device client");
    };
    let first = authorize_device(ctx, front, &d_id).await?;
    let row1 = device_row(pool, &first.device_code).await?;
    let want_uri = format!("{issuer}/device");
    p.check(
        &format!("[DG1{tag}] Create client stores a public device client; /device_authorization -> 200 no-store, a code pair, the issuer's verification URIs, the default lifetime, the 5 s interval; the row holds the forwarded IP and User-Agent"),
        dc.status == 303
            && dc.toast.starts_with("Client created")
            && first.status == 200
            && first.no_store
            && !first.device_code.is_empty()
            && user_code_shaped(&first.user_code)
            && s(&first.body, "verification_uri") == want_uri
            && s(&first.body, "verification_uri_complete") == format!("{want_uri}?user_code={}", first.user_code)
            && (1..=DEFAULT_TTL_SECS).contains(&first.expires_in)
            && first.expires_in > DEFAULT_TTL_SECS - 60
            && first.interval == i64::from(INTERVAL_SECS)
            && row1.as_ref().is_some_and(|r| {
                r.status == "pending" && r.requested_ip == DEVICE_CLIENT && r.user_agent.as_deref() == Some(DEVICE_AGENT) && !r.polled
            }),
        format!("client=({}) issued=({}) row={row1:?}", dc.detail(), first.detail()),
    );
    if first.device_code.is_empty() || first.user_code.is_empty() {
        bail!("fixture: [DG1] issued no code pair");
    }

    // The user, registered over the op path; the browser signs in with the same password.
    let email = format!("dg-{nonce}@test.local");
    let password = format!("{USER_PASSWORD}-{nonce}");
    let register = serde_json::json!({ "email": email, "password": password, "displayName": "DgA", "clientId": accountsapi::DEV_GAME_CLIENT_ID });
    let (reg_code, reg) = post_json(ctx, &format!("{front}/accounts/register"), register).await?;
    let pid = s(&reg, "user_id");
    if !(200..300).contains(&reg_code) || pid.is_empty() {
        bail!("fixture: /accounts/register -> {reg_code} {reg}");
    }

    // [DG2] the first poll of the pending code, its stamp compared with the database clock read
    // before it.
    let before: String = sqlx::query_scalar("SELECT now()::text")
        .fetch_one(pool)
        .await
        .context("read the database clock")?;
    let (c2, t2) = poll(ctx, front, &d_id, &first.device_code).await?;
    let row2 = device_row(pool, &first.device_code).await?;
    let stamped: Option<bool> = sqlx::query_scalar(
        "SELECT last_polled_at >= $2::timestamptz FROM accounts.device_codes WHERE device_code_digest = $1",
    )
    .bind(digest(&first.device_code))
    .bind(&before)
    .fetch_optional(pool)
    .await
    .context("read a device code's last poll")?;
    p.check(
        &format!("[DG2{tag}] the first poll of a pending device_code -> 400 authorization_pending, the poll stamped at the database's now"),
        c2 == 400 && s(&t2, "error") == "authorization_pending" && stamped == Some(true) && row2.as_ref().is_some_and(|r| r.status == "pending"),
        format!("code={c2} error={:?} stamped_since_before={stamped:?} row={row2:?}", s(&t2, "error")),
    );

    // [DG3] a second poll inside the interval, its last poll pinned to now.
    set_polled(pool, &first.device_code, false).await?;
    let (c3, t3) = poll(ctx, front, &d_id, &first.device_code).await?;
    let row3 = device_row(pool, &first.device_code).await?;
    p.check(
        &format!("[DG3{tag}] a second poll of the same device_code inside its interval -> 400 slow_down, the row's interval grown by 5 s"),
        c3 == 400 && s(&t3, "error") == "slow_down" && row3.as_ref().is_some_and(|r| r.interval_secs == 2 * INTERVAL_SECS),
        format!("code={c3} error={:?} interval_before={:?} row={row3:?}", s(&t3, "error"), row2.as_ref().map(|r| r.interval_secs)),
    );

    // [DG4] signed out, the complete URI -> the hosted form -> back -> the confirm screen.
    let complete = path_of(&s(&first.body, "verification_uri_complete"));
    let out = browse(|| {
        ctx.http_noredirect
            .get(format!("{front}{complete}"))
            .header("X-Forwarded-For", BROWSER_CLIENT)
    })
    .await?;
    let return_to = query(&format!("{front}{}", out.location), "return_to");
    let signed = sign_in(ctx, front, &out.location, &return_to, &email, &password, BROWSER_CLIENT).await?;
    let session = cookie_value(&set_cookie(&signed.cookies, SESSION));
    let browser = Browser {
        ctx,
        front,
        session: &session,
    };
    let confirm = browser.get(&return_to).await?;
    let csrf = csrf_of(&confirm.body);
    p.check(
        &format!("[DG4{tag}] signed out, verification_uri_complete -> the hosted form -> back to the code; the confirm screen shows the client, the code, the forwarded device IP, its User-Agent and the session lifetime"),
        out.status == 303
            && out.location.starts_with(&format!("{LOGIN}?return_to="))
            && return_to == format!("{DEVICE}?user_code={}", first.user_code)
            && signed.status == 303
            && signed.location == return_to
            && !session.is_empty()
            && confirm.status == 200
            && confirm.body.contains(&display)
            && confirm.body.contains(&first.user_code)
            && confirm.body.contains(DEVICE_CLIENT)
            && confirm.body.contains(DEVICE_AGENT)
            && confirm.body.contains("(reported by the device)")
            && confirm.body.contains("Session lasts")
            && !csrf.is_empty(),
        format!(
            "device={} loc={:?} return_to={:?} sign_in={} loc_is_return_to={} session={} confirm={} client={} code={} ip={} agent={} csrf={} body={:?}",
            out.status,
            cut(&out.location),
            cut(&return_to),
            signed.status,
            signed.location == return_to,
            !session.is_empty(),
            confirm.status,
            confirm.body.contains(&display),
            confirm.body.contains(&first.user_code),
            confirm.body.contains(DEVICE_CLIENT),
            confirm.body.contains(DEVICE_AGENT),
            !csrf.is_empty(),
            cut(&confirm.body)
        ),
    );
    if session.is_empty() || csrf.is_empty() {
        bail!("fixture: [DG4] left no browser session or no confirm screen csrf for the later checks");
    }

    // [DG5] approve with a csrf that is not the session's, with none, then with the confirm screen's.
    let forged = browser
        .decide(APPROVE, &first.user_code, Some(&format!("forged-{nonce}")))
        .await?;
    let missing = browser.decide(APPROVE, &first.user_code, None).await?;
    let row5a = device_row(pool, &first.device_code).await?;
    let approved = browser.decide(APPROVE, &first.user_code, Some(&csrf)).await?;
    let row5 = device_row(pool, &first.device_code).await?;
    p.check(
        &format!("[DG5{tag}] /device/approve with a csrf not the session's or none -> exactly 403, the code still pending; with the confirm screen's -> 200 connected, the row approved for the user"),
        forged.status == 403
            && forged.body.contains("This page expired")
            && missing.status == 403
            && missing.body.contains("This page expired")
            && row5a.as_ref().is_some_and(|r| r.status == "pending" && r.user_id.is_none())
            && approved.status == 200
            && approved.body.contains("is connected")
            && row5.as_ref().is_some_and(|r| r.status == "approved" && r.user_id.as_deref() == Some(pid.as_str())),
        format!(
            "forged={} missing={} after_refused={row5a:?} approve={} connected={} row={row5:?}",
            forged.status,
            missing.status,
            approved.status,
            approved.body.contains("is connected")
        ),
    );

    // [DG6] the next on-time poll gives tokens the front door's verifier accepts.
    set_polled(pool, &first.device_code, true).await?;
    let (c6, t6) = poll(ctx, front, &d_id, &first.device_code).await?;
    let (access, refresh) = (s(&t6, "access_token"), s(&t6, "refresh_token"));
    let (me_code, me) = accounts_me(ctx, front, &access).await?;
    let sid = s(&jwt_parts(&access).1, "sid");
    let row6 = device_row(pool, &first.device_code).await?;
    p.check(
        &format!("[DG6{tag}] the on-time poll of the approved device_code -> 200 Bearer JWT, refresh, id_token, scope openid; /accounts/me accepts it as the user; the row's family is the token's sid"),
        c6 == 200
            && s(&t6, "token_type") == "Bearer"
            && access.split('.').count() == 3
            && !refresh.is_empty()
            && !s(&t6, "id_token").is_empty()
            && s(&t6, "scope") == "openid"
            && me_code == 200
            && s(&me, "user_id") == pid
            && !sid.is_empty()
            && row6.as_ref().is_some_and(|r| r.family_id.as_deref() == Some(sid.as_str())),
        format!(
            "code={c6} error={:?} refresh={} id_token={} scope={:?} me={me_code} me_pid={:?} sid={sid:?} row={row6:?}",
            s(&t6, "error"),
            !refresh.is_empty(),
            !s(&t6, "id_token").is_empty(),
            s(&t6, "scope"),
            s(&me, "user_id")
        ),
    );

    // [DG7] a second code, denied on its confirm screen, then polled.
    let second = authorize_device(ctx, front, &d_id).await?;
    if second.status != 200 || second.device_code.is_empty() {
        bail!("fixture: [DG7] /device_authorization -> {}", second.detail());
    }
    let shown = browser
        .get(&path_of(&s(&second.body, "verification_uri_complete")))
        .await?;
    let denied = browser
        .decide(DENY, &second.user_code, Some(&csrf_of(&shown.body)))
        .await?;
    let row7 = device_row(pool, &second.device_code).await?;
    let (c7, t7) = poll(ctx, front, &d_id, &second.device_code).await?;
    p.check(
        &format!("[DG7{tag}] a code denied on its confirm screen -> 200 not connected, the row denied; its poll -> 400 access_denied"),
        shown.status == 200
            && denied.status == 200
            && denied.body.contains("Device not connected")
            && row7.as_ref().is_some_and(|r| r.status == "denied")
            && c7 == 400
            && s(&t7, "error") == "access_denied",
        format!("confirm={} deny={} not_connected={} row={row7:?} poll={c7} error={:?}", shown.status, denied.status, denied.body.contains("Device not connected"), s(&t7, "error")),
    );

    // [DG8] [DG6]'s device_code replayed: refused, and its first redemption's family revoked.
    let (c8, t8) = poll(ctx, front, &d_id, &first.device_code).await?;
    let since = Instant::now();
    let family = count(
        pool,
        "SELECT count(*) FROM accounts.token_families WHERE id::text = $1",
        &sid,
    )
    .await?;
    let revocations = count(
        pool,
        "SELECT count(*) FROM accounts.token_revocations WHERE family_id::text = $1",
        &sid,
    )
    .await?;
    let bearer = until_refused(since, || async { Ok(accounts_me(ctx, front, &access).await?.0) }).await?;
    let rotate = [("grant_type", "refresh_token"), ("refresh_token", refresh.as_str())];
    let (dead, dead_body) = post_form(ctx, &format!("{front}{TOKEN}"), &Auth::Public(&d_id), &rotate).await?;
    p.check(
        &format!("[DG8{tag}] a redeemed device_code polled again -> 400 invalid_grant, no token; its family is revoked, the bearer refused within the pull bound, the refresh token invalid_grant"),
        c8 == 400
            && s(&t8, "error") == "invalid_grant"
            && s(&t8, "access_token").is_empty()
            && family == 0
            && revocations == 1
            && bearer.refused
            && dead == 400
            && s(&dead_body, "error") == "invalid_grant",
        format!(
            "code={c8} error={:?} family_rows={family} family_revocations={revocations} bearer=({bearer}) refresh={dead} refresh_error={:?}",
            s(&t8, "error"),
            s(&dead_body, "error")
        ),
    );
    Ok(())
}

/// What `/device_authorization` answered: its status, whether it was `no-store`, and the body
/// with its members read out.
struct Issued {
    status: u16,
    no_store: bool,
    body: Value,
    device_code: String,
    user_code: String,
    expires_in: i64,
    interval: i64,
}

impl Issued {
    fn detail(&self) -> String {
        format!(
            "status={} no_store={} device_code={} user_code={:?} expires_in={} interval={} uri={:?} complete={:?} error={:?}",
            self.status,
            self.no_store,
            !self.device_code.is_empty(),
            self.user_code,
            self.expires_in,
            self.interval,
            s(&self.body, "verification_uri"),
            s(&self.body, "verification_uri_complete"),
            s(&self.body, "error")
        )
    }
}

/// A code pair for `client_id` with scope `openid`, asked as the device: its forwarded client
/// and User-Agent.
async fn authorize_device(ctx: &Ctx, front: &str, client_id: &str) -> Result<Issued> {
    let url = format!("{front}{DEVICE_AUTHORIZATION}");
    let form = [("client_id", client_id), ("scope", "openid")];
    let r = patient(|| {
        ctx.http
            .post(&url)
            .header("X-Forwarded-For", DEVICE_CLIENT)
            .header(USER_AGENT, DEVICE_AGENT)
            .form(&form)
    })
    .await
    .with_context(|| format!("POST {url}"))?;
    let status = r.status().as_u16();
    let no_store = r
        .headers()
        .get(CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("no-store"));
    let body: Value =
        serde_json::from_str(&r.text().await.with_context(|| format!("read POST {url}"))?).unwrap_or(Value::Null);
    let int = |k: &str| body.get(k).and_then(Value::as_i64).unwrap_or_default();
    let (expires_in, interval) = (int("expires_in"), int("interval"));
    Ok(Issued {
        status,
        no_store,
        device_code: s(&body, "device_code"),
        user_code: s(&body, "user_code"),
        expires_in,
        interval,
        body,
    })
}

/// One poll of `device_code` by the public `client_id` at `/token`.
async fn poll(ctx: &Ctx, front: &str, client_id: &str, device_code: &str) -> Result<(u16, Value)> {
    let form = [("grant_type", DEVICE_CODE), ("device_code", device_code)];
    post_form(ctx, &format!("{front}{TOKEN}"), &Auth::Public(client_id), &form).await
}

/// Whether `code` is shown as D3 says: `XXXX-XXXX` from the user code alphabet.
fn user_code_shaped(code: &str) -> bool {
    code.len() == 9
        && code.char_indices().all(|(i, c)| {
            if i == 4 {
                c == '-'
            } else {
                USER_CODE_ALPHABET.contains(c)
            }
        })
}

/// The path and query of the absolute `url`, so the request goes to the front under test.
fn path_of(url: &str) -> String {
    reqwest::Url::parse(url)
        .map(|u| match u.query() {
            Some(q) => format!("{}?{q}", u.path()),
            None => u.path().to_string(),
        })
        .unwrap_or_default()
}

/// The `csrf` hidden field of a confirm screen, empty when it has none.
fn csrf_of(html: &str) -> String {
    extract_form_fields(html)
        .into_iter()
        .find(|(k, _)| k == "csrf")
        .map(|(_, v)| v)
        .unwrap_or_default()
}

/// The signed-in browser of the pass: its front and the `swarog_session` it presents, as
/// `BROWSER_CLIENT`.
struct Browser<'a> {
    ctx: &'a Ctx,
    front: &'a str,
    session: &'a str,
}

impl Browser<'_> {
    /// GET a hosted page, never following a redirect.
    async fn get(&self, path: &str) -> Result<Answer> {
        let cookie = format!("{SESSION}={}", self.session);
        let url = format!("{}{path}", self.front);
        browse(|| {
            self.ctx
                .http_noredirect
                .get(&url)
                .header("X-Forwarded-For", BROWSER_CLIENT)
                .header(COOKIE, &cookie)
        })
        .await
    }

    /// POSTs a confirm screen's decision form to `action`, its `csrf` field left out when `None`.
    async fn decide(&self, action: &str, user_code: &str, csrf: Option<&str>) -> Result<Answer> {
        let cookie = format!("{SESSION}={}", self.session);
        let url = format!("{}{action}", self.front);
        let mut form = vec![("user_code", user_code)];
        form.extend(csrf.map(|c| ("csrf", c)));
        browse(|| {
            self.ctx
                .http_noredirect
                .post(&url)
                .header("X-Forwarded-For", BROWSER_CLIENT)
                .header(COOKIE, &cookie)
                .form(&form)
        })
        .await
    }
}

/// One device code row as accounts stores it.
#[derive(Debug)]
struct DeviceRow {
    status: String,
    interval_secs: i32,
    requested_ip: String,
    user_agent: Option<String>,
    user_id: Option<String>,
    polled: bool,
    family_id: Option<String>,
}

fn digest(device_code: &str) -> Vec<u8> {
    Sha256::digest(device_code.as_bytes()).to_vec()
}

/// The row of `device_code`, read by its digest; `None` when no row holds it.
async fn device_row(pool: &PgPool, device_code: &str) -> Result<Option<DeviceRow>> {
    type Row = (
        String,
        i32,
        String,
        Option<String>,
        Option<String>,
        bool,
        Option<String>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT status, interval_secs, requested_ip, user_agent, user_id::text, last_polled_at IS NOT NULL, family_id::text \
           FROM accounts.device_codes WHERE device_code_digest = $1",
    )
    .bind(digest(device_code))
    .fetch_optional(pool)
    .await
    .context("read a device code row")?;
    Ok(row.map(
        |(status, interval_secs, requested_ip, user_agent, user_id, polled, family_id)| DeviceRow {
            status,
            interval_secs,
            requested_ip,
            user_agent,
            user_id,
            polled,
            family_id,
        },
    ))
}

/// Pins the row's last poll so the next poll is too soon (now) or on time (an hour back):
/// persisted state, so no check waits out or races the interval on the wall clock.
async fn set_polled(pool: &PgPool, device_code: &str, on_time: bool) -> Result<()> {
    sqlx::query(
        "UPDATE accounts.device_codes \
            SET last_polled_at = CASE WHEN $2 THEN now() - interval '1 hour' ELSE now() END \
          WHERE device_code_digest = $1",
    )
    .bind(digest(device_code))
    .bind(on_time)
    .execute(pool)
    .await
    .context("pin a device code's last poll")?;
    Ok(())
}
