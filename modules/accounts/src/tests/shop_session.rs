//! The shop's session routes over a real listener against the live database. A child of `tests` so
//! it reuses that module's live-DB harness.

use accountsapi::grant_types::{GUEST as GUEST_GRANT, PASSWORD as PASSWORD_GRANT, REFRESH_TOKEN};
use accountsapi::Profile as _;
use serde_json::json;

use super::hosted_login::{client, set_cookie};
use super::password_reset::{forget, forget_quota, until_counted};
use super::refresh::set_used_at_offset;
use super::*;
use crate::store::one_time::Quota;
use crate::web::shop::{self, ShopConfig, DEFAULT_VERIFICATION_MAILS, MARKER_HEADER, REFRESH_COOKIE};

const ORIGIN: &str = "https://shop.test";
const AGENT: &str = "KovanBrowser/1.0";
const ROUTES: [&str; 11] = [
    "register",
    "login",
    "guest",
    "guest/register",
    "refresh",
    "logout",
    "password",
    "password/reset-request",
    "password/reset",
    "email/verification-request",
    "email/verification",
];

/// A deployment's limit no test reaches, in a row of its own: the real one bounds a local shop on this database.
pub(super) fn test_quota() -> Quota {
    Quota {
        key: b"test-deployment".to_vec(),
        ..Quota::of_deployment(i32::MAX)
    }
}

fn config(client_id: &str) -> ShopConfig {
    let parsed = ShopConfig::parse(
        client_id,
        "https://shop.test,http://localhost:5173",
        "https://shop.test/kovan/",
        "",
    );
    ShopConfig {
        verification_quota: test_quota(),
        ..parsed.unwrap().unwrap()
    }
}

fn bucket(burst: u32) -> Arc<httpmw::IpLimiter> {
    httpmw::IpLimiter::new("accounts_shop_test", 0.001, burst)
}

async fn serve_router(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    format!("http://{addr}")
}

pub(super) async fn serve_for(svc: &Arc<Service>, client_id: &str, burst: u32) -> String {
    let limiter = crate::web::LoginLimiter::new(bucket(burst), Vec::new());
    serve_router(shop::router(svc.clone(), true, limiter, config(client_id))).await
}

/// The routes in a deployment whose verification mails `quota` bounds.
pub(super) async fn serve_bounded(svc: &Arc<Service>, quota: Quota) -> String {
    let config = ShopConfig {
        verification_quota: quota,
        ..config(TEST_CLIENT_ID)
    };
    let limiter = crate::web::LoginLimiter::new(bucket(1000), Vec::new());
    serve_router(shop::router(svc.clone(), true, limiter, config)).await
}

pub(super) async fn serve(svc: &Arc<Service>) -> String {
    serve_for(svc, TEST_CLIENT_ID, 1000).await
}

/// A request the guard lets through, with `cookie` when the browser holds one.
pub(super) fn request(
    base: &str,
    route: &str,
    cookie: Option<&str>,
    body: serde_json::Value,
) -> reqwest::RequestBuilder {
    let req = client()
        .post(format!("{base}/accounts/session/{route}"))
        .header("origin", ORIGIN)
        .header(MARKER_HEADER, "1")
        .header("user-agent", AGENT)
        .json(&body);
    match cookie {
        Some(token) => req.header("cookie", format!("{REFRESH_COOKIE}={token}")),
        None => req,
    }
}

pub(super) async fn post(base: &str, route: &str, cookie: Option<&str>, body: serde_json::Value) -> Answer {
    Answer::read(request(base, route, cookie, body).send().await.unwrap()).await
}

pub(super) struct Answer {
    pub(super) status: u16,
    /// The `Set-Cookie` line of the refresh cookie, empty without one.
    pub(super) cookie: String,
    retry_after: bool,
    pub(super) text: String,
}

impl Answer {
    pub(super) async fn read(resp: reqwest::Response) -> Answer {
        let has_cookie = resp.headers().contains_key("set-cookie");
        Answer {
            status: resp.status().as_u16(),
            cookie: if has_cookie {
                set_cookie(&resp, REFRESH_COOKIE)
            } else {
                String::new()
            },
            retry_after: resp.headers().contains_key("retry-after"),
            text: resp.text().await.unwrap(),
        }
    }

    pub(super) fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.text).unwrap_or_default()
    }

    pub(super) fn field(&self, name: &str) -> String {
        self.json()[name].as_str().unwrap_or_default().to_string()
    }

    /// The refresh token inside the cookie.
    pub(super) fn refresh(&self) -> String {
        let value = self.cookie.split(';').next().unwrap_or_default();
        value.split_once('=').map(|(_, v)| v.to_string()).unwrap_or_default()
    }

    /// The session (token family) of the access token.
    pub(super) fn sid(&self) -> String {
        unverified_claims(&self.field("token"))["sid"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

pub(super) fn email() -> String {
    format!("shop-{}@test.local", suffix()).to_lowercase()
}

/// Registers `email` through the route and waits for the mail that follows, then removes every trace of it, so a
/// test starts with an account nobody asked a mail for.
pub(super) async fn register(pool: &PgPool, base: &str, email: &str) -> Answer {
    let answer = post(
        base,
        "register",
        None,
        json!({ "email": email, "password": PW, "display_name": "Ann" }),
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.text);
    until_counted(pool, email).await;
    forget(pool, email).await;
    forget_quota(pool, &Quota::of_account(&answer.field("user_id"))).await;
    sqlx::query("DELETE FROM accounts.one_time_tokens WHERE user_id = $1::uuid")
        .bind(answer.field("user_id"))
        .execute(pool)
        .await
        .unwrap();
    answer
}

pub(super) async fn family_exists(pool: &PgPool, sid: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts.token_families WHERE id = $1::uuid)")
        .bind(sid)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[test]
fn settings_are_all_or_nothing_and_malformed_ones_are_refused() {
    let (id, origins, base) = (
        "shop",
        "https://shop.test,http://localhost:5173",
        "https://shop.test/kovan/",
    );
    assert!(ShopConfig::parse("", "", "", "").unwrap().is_none(), "unset is off");
    assert!(ShopConfig::parse(" ", "", "", "7").unwrap().is_none(), "blank is unset");
    let parsed = ShopConfig::parse(id, origins, base, "").unwrap().unwrap();
    assert_eq!(parsed.verification_quota.limit, DEFAULT_VERIFICATION_MAILS);
    let chosen = ShopConfig::parse(id, origins, base, " 7 ").unwrap().unwrap();
    assert_eq!(chosen.verification_quota.limit, 7);
    for bad in ["0", "-1", "1.5", "many", "2147483648"] {
        for id in ["", id] {
            let Err(err) = ShopConfig::parse(id, origins, base, bad) else {
                panic!("accepted {bad:?}");
            };
            let names = err.to_string().contains("ACCOUNTS_SHOP_VERIFICATION_MAILS_PER_HOUR");
            assert!(names, "{err}");
        }
    }
    assert_eq!(parsed.origins, ["https://shop.test", "http://localhost:5173"]);

    // What `devctl` gives a local monolith (`DEV_SHOP_SESSION_ENV` in tools/processctl).
    let dev = "http://localhost:8080,http://127.0.0.1:8080,http://localhost:5173,http://127.0.0.1:5173";
    let parsed = ShopConfig::parse("dev-game", dev, "http://localhost:8080/kovan/", "")
        .unwrap()
        .unwrap();
    assert_eq!(parsed.origins.len(), 4);

    for (id, origins, base, names) in [
        ("", origins, base, "ACCOUNTS_SHOP_CLIENT_ID"),
        (id, "", base, "ACCOUNTS_SHOP_ORIGINS"),
        (id, origins, "", "ACCOUNTS_SHOP_BASE_URL"),
        ("a b", origins, base, "ACCOUNTS_SHOP_CLIENT_ID"),
        (id, "*", base, "ACCOUNTS_SHOP_ORIGINS"),
        (id, "null", base, "ACCOUNTS_SHOP_ORIGINS"),
        (id, "https://shop.test/", base, "ACCOUNTS_SHOP_ORIGINS"),
        (id, "https://shop.test:443", base, "ACCOUNTS_SHOP_ORIGINS"),
        (id, "https://shop.test,", base, "ACCOUNTS_SHOP_ORIGINS"),
        (id, "ftp://shop.test", base, "ACCOUNTS_SHOP_ORIGINS"),
        (id, origins, "https://shop.test/kovan", "ACCOUNTS_SHOP_BASE_URL"),
        (id, origins, "https://shop.test/?a=/", "ACCOUNTS_SHOP_BASE_URL"),
        (id, origins, "/kovan/", "ACCOUNTS_SHOP_BASE_URL"),
        (
            id,
            origins,
            &format!("https://shop.test/{}/", "a".repeat(1024)),
            "ACCOUNTS_SHOP_BASE_URL",
        ),
        (id, origins, "https://other.test/", "ACCOUNTS_SHOP_BASE_URL"),
    ] {
        let Err(err) = ShopConfig::parse(id, origins, base, "") else {
            panic!("accepted {id:?} {origins:?} {base:?}");
        };
        assert!(err.to_string().contains(names), "{err}");
    }
}

/// Invariant 7, through the router `init` mounts: without the settings no route exists.
#[tokio::test(flavor = "multi_thread")]
async fn init_mounts_the_routes_only_when_configured() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    for (shop, status) in [(None, 404), (Some(config(TEST_CLIENT_ID)), 401)] {
        let transport = asyncevents::testing::transport(pool.clone());
        let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
        let accounts = Accounts::new();
        accounts.register(&ctx).unwrap();
        let providers = crate::providers::ProviderConfig::from_vars(&Default::default()).unwrap();
        accounts
            .init_with(
                &ctx,
                providers,
                false,
                Vec::new(),
                accountsapi::DEFAULT_OIDC_ISSUER,
                shop,
            )
            .unwrap();
        let base = serve_router(ctx.take_router()).await;
        if status == 404 {
            for route in ROUTES {
                assert_eq!(post(&base, route, None, json!({})).await.status, 404, "{route}");
            }
        }
        assert_eq!(post(&base, "refresh", None, json!({})).await.status, status);
    }
}

/// Every route sits behind the guard, and a refused request never reaches its handler: the good
/// credentials it carries mint nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_guard_refuses_a_foreign_origin_a_missing_marker_and_a_form() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await;
    let body = json!({ "email": email, "password": PW }).to_string();
    let send = |route: &str, headers: Vec<(&'static str, &'static str)>, body: String| {
        let mut req = client().post(format!("{base}/accounts/session/{route}")).body(body);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        req.send()
    };
    const JSON: (&str, &str) = ("content-type", "application/json");
    const MARK: (&str, &str) = (MARKER_HEADER, "1");
    const FROM: (&str, &str) = ("origin", ORIGIN);
    let mut answers = Vec::new();
    for route in ROUTES {
        for (what, headers, status) in [
            ("no origin", vec![JSON, MARK], 403),
            (
                "a foreign origin",
                vec![JSON, MARK, ("origin", "https://evil.test")],
                403,
            ),
            ("a null origin", vec![JSON, MARK, ("origin", "null")], 403),
            (
                "a longer host",
                vec![JSON, MARK, ("origin", "https://shop.test.evil.test")],
                403,
            ),
            (
                "two origins",
                vec![JSON, MARK, FROM, ("origin", "https://evil.test")],
                403,
            ),
            (
                "a matching Host only",
                vec![JSON, MARK, ("x-forwarded-host", "shop.test")],
                403,
            ),
            ("no marker", vec![JSON, FROM], 403),
            ("another marker", vec![JSON, FROM, (MARKER_HEADER, "0")], 403),
            ("a text body", vec![("content-type", "text/plain"), MARK, FROM], 415),
            (
                "a form body",
                vec![("content-type", "application/x-www-form-urlencoded"), MARK, FROM],
                415,
            ),
        ] {
            let resp = send(route, headers, body.clone()).await.unwrap();
            let no_cors = !resp.headers().contains_key("access-control-allow-origin");
            answers.push((
                route,
                what,
                status,
                resp.status().as_u16(),
                no_cors,
                Answer::read(resp).await.cookie,
            ));
        }
    }
    let malformed = send("login", vec![JSON, MARK, FROM], "{\"password\":7}".into())
        .await
        .unwrap();
    let malformed = Answer::read(malformed).await;
    let get = client()
        .get(format!("{base}/accounts/session/login"))
        .header("origin", ORIGIN);
    let get = get
        .header(MARKER_HEADER, "1")
        .header("content-type", "application/json")
        .send()
        .await
        .unwrap();
    let sessions = svc
        .list_sessions(Identity::user(user.field("user_id")))
        .await
        .unwrap()
        .len();
    cleanup_user(&pool, &user.field("user_id")).await;

    for (route, what, expected, status, no_cors, cookie) in answers {
        assert_eq!(status, expected, "{route} with {what}");
        assert!(no_cors && cookie.is_empty(), "{route} with {what}");
    }
    assert_eq!(malformed.status, 400);
    assert_eq!(get.status(), 405, "each route is a POST");
    assert_eq!(sessions, 1, "only the registration minted");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_sets_the_cookie_and_the_session_says_what_it_is() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let registered = register(&pool, &base, &email).await;
    let login = post(&base, "login", None, json!({ "email": email, "password": PW })).await;
    let guest = post(&base, "guest", None, json!({})).await;
    let user = registered.field("user_id");
    let sessions = svc.list_sessions(Identity::user(&user)).await.unwrap();
    let guest_sessions = svc.list_sessions(Identity::user(guest.field("user_id"))).await.unwrap();
    let verified = svc.tokens.verify_access(&login.field("token")).await.unwrap();
    cleanup_user(&pool, &user).await;
    cleanup_user(&pool, &guest.field("user_id")).await;

    for answer in [&registered, &login, &guest] {
        assert_eq!(answer.status, 200, "{}", answer.text);
        let expected = format!(
            "{REFRESH_COOKIE}={}; HttpOnly; SameSite=Strict; Path=/accounts/session; Max-Age=2592000; Secure",
            answer.refresh()
        );
        assert_eq!(answer.cookie, expected);
        assert_eq!(answer.refresh().len(), 43);
        let body = answer.json();
        let mut keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["access_expires_in_secs", "token", "user_id"],
            "nothing else, the guest's device secret included"
        );
    }
    assert!(verified.is_some());
    // The page finds its own session by the `sid` of its access token.
    let mine = sessions.iter().find(|s| s.id == login.sid()).expect("listed by sid");
    assert_eq!(
        (mine.user_agent.as_deref(), mine.ip.as_deref(), mine.grant_kind.as_str()),
        (Some(AGENT), Some("127.0.0.1"), "password")
    );
    assert_eq!(sessions.len(), 2);
    assert_eq!(guest_sessions[0].user_agent.as_deref(), Some(AGENT));
    assert_eq!(guest_sessions[0].grant_kind, "guest");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_email_and_a_wrong_password_answer_alike() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await.field("user_id");
    let wrong = post(&base, "login", None, json!({ "email": email, "password": "no" })).await;
    let unknown = post(
        &base,
        "login",
        None,
        json!({ "email": self::email(), "password": "no" }),
    )
    .await;
    cleanup_user(&pool, &user).await;
    assert_eq!((wrong.status, &wrong.text), (401, &unknown.text));
    assert_eq!(unknown.status, 401);
    assert!(wrong.cookie.is_empty() && unknown.cookie.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_email_never_becomes_the_public_name() {
    const EMOJI_NAME: &str = "\u{1f469}\u{200d}\u{1f680} Ann \u{2764}\u{fe0f}";
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let mut refused = Vec::new();
    for name in [
        email.to_uppercase(),
        format!("me <{email}>"),
        email.replace('@', "\u{200d}@"),
        "a\u{7}b".into(),
        "a\u{200b}b".into(),
        "\u{202e}nnA".into(),
        "\u{200d}".into(),
        email.replace('@', "\u{fe0f}@"),
        email.replace('.', "\u{3164}."),
        email.replace('@', "\u{fe00}\u{200d}@"),
        email.replace('@', "\u{e0101}@"),
        "\u{3164}".into(),
        "\u{3164} \u{fe0f}\u{ffa0}".into(),
        "\u{2800}".into(),
    ] {
        let body = json!({ "email": email, "password": PW, "display_name": name });
        refused.push(post(&base, "register", None, body).await.status);
    }
    let mut not_emails = Vec::new();
    for bad in ["ann", "a@x..io", "a\u{200b}@x.io", "€@x.io", "a@１.２.３.４"] {
        let body = json!({ "email": bad, "password": PW });
        not_emails.push(post(&base, "register", None, body).await.status);
        let body = json!({ "email": bad });
        not_emails.push(post(&base, "password/reset-request", None, body).await.status);
    }
    let unnamed = post(
        &base,
        "register",
        None,
        json!({ "email": email, "password": PW, "display_name": "  " }),
    )
    .await;
    let taken = post(&base, "register", None, json!({ "email": email, "password": PW })).await;
    let user = unnamed.field("user_id");
    let handle = handle_of(&svc, &user).await;
    until_counted(&pool, &email).await;
    forget(&pool, &email).await;
    cleanup_user(&pool, &user).await;
    let other = self::email();
    let body = json!({ "email": other, "password": PW, "display_name": EMOJI_NAME });
    let emoji = post(&base, "register", None, body).await;
    let emoji_handle = handle_of(&svc, &emoji.field("user_id")).await;
    until_counted(&pool, &other).await;
    forget(&pool, &other).await;
    cleanup_user(&pool, &emoji.field("user_id")).await;
    assert_eq!(refused, [400; 14]);
    assert!(emoji_handle.starts_with(EMOJI_NAME), "{emoji_handle}");
    assert_eq!(not_emails, [400; 10]);
    assert!(handle.starts_with("customer:"), "{handle}");
    assert_eq!(taken.status, 409);
}

#[tokio::test]
async fn closed_registration_is_a_404_here_too() {
    let svc = super::registration_gate::gated_service(false);
    let base = serve(&svc).await;
    let answer = post(&base, "register", None, json!({ "email": email(), "password": PW })).await;
    assert_eq!((answer.status, answer.cookie.as_str()), (404, ""));
}

/// Two tabs refreshing the same cookie at once both stay signed in, on one successor.
#[tokio::test(flavor = "multi_thread")]
async fn two_refreshes_at_once_answer_the_same_successor() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let first = register(&pool, &base, &email()).await;
    let cookie = first.refresh();
    let (a, b) = tokio::join!(
        post(&base, "refresh", Some(&cookie), json!({})),
        post(&base, "refresh", Some(&cookie), json!({}))
    );
    let next = post(&base, "refresh", Some(&a.refresh()), json!({})).await;
    cleanup_user(&pool, &first.field("user_id")).await;
    assert_eq!((a.status, b.status, next.status), (200, 200, 200));
    assert_eq!(a.refresh(), b.refresh());
    assert_ne!(a.refresh(), cookie);
    assert_eq!(a.sid(), first.sid());
}

#[tokio::test(flavor = "multi_thread")]
async fn reuse_after_the_grace_ends_the_session_and_clears_the_cookie() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let first = register(&pool, &base, &email()).await;
    let next = post(&base, "refresh", Some(&first.refresh()), json!({})).await;
    set_used_at_offset(&pool, &first.refresh(), -31.0).await;
    let replay = post(&base, "refresh", Some(&first.refresh()), json!({})).await;
    let successor = post(&base, "refresh", Some(&next.refresh()), json!({})).await;
    cleanup_user(&pool, &first.field("user_id")).await;
    assert_eq!((next.status, replay.status, successor.status), (200, 401, 401));
    assert_eq!(
        replay.cookie,
        format!("{REFRESH_COOKIE}=; HttpOnly; SameSite=Strict; Path=/accounts/session; Max-Age=0; Secure")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_ends_the_session_and_a_revoked_one_cannot_refresh() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let first = register(&pool, &base, &email).await;
    let user = first.field("user_id");
    let second = post(&base, "login", None, json!({ "email": email, "password": PW })).await;
    let revoked = svc.revoke_session(Identity::user(&user), second.sid()).await.unwrap();
    let after_revoke = post(&base, "refresh", Some(&second.refresh()), json!({})).await;
    let out = post(&base, "logout", Some(&first.refresh()), json!({})).await;
    let after_logout = post(&base, "refresh", Some(&first.refresh()), json!({})).await;
    let bearer = svc.tokens.verify_access(&first.field("token")).await.unwrap();
    let again = post(&base, "logout", Some(&first.refresh()), json!({})).await;
    let none = post(&base, "logout", None, json!({})).await;
    cleanup_user(&pool, &user).await;
    assert!(revoked.revoked);
    assert_eq!((after_revoke.status, after_logout.status), (401, 401));
    assert_eq!((out.status, again.status, none.status), (204, 204, 204));
    assert!(out.cookie.contains("=; ") && out.cookie.contains("Max-Age=0"));
    assert!(bearer.is_none(), "the access token ends with the session");
}

/// The routes take only a token of the shop's own client.
#[tokio::test(flavor = "multi_thread")]
async fn another_clients_token_neither_refreshes_nor_signs_out() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let shop_client = insert_client(&pool, &[PASSWORD_GRANT, GUEST_GRANT, REFRESH_TOKEN]).await;
    let base = serve_for(&svc, &shop_client, 1000).await;
    let other = svc.create_guest(test_client()).await.unwrap();
    let refresh = post(&base, "refresh", Some(&other.refresh_token), json!({})).await;
    let logout = post(&base, "logout", Some(&other.refresh_token), json!({})).await;
    let still = svc.refresh(other.refresh_token.clone()).await;
    cleanup_user(&pool, &other.user_id).await;
    delete_client(&pool, &shop_client).await;
    assert_eq!((refresh.status, logout.status), (401, 204));
    assert!(still.is_ok(), "the other client's session is untouched");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_sign_in_ends_the_session_the_browser_held() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await;
    let guest = post(&base, "guest", None, json!({})).await;
    let held = guest.refresh();
    let wrong = post(&base, "login", Some(&held), json!({ "email": email, "password": "no" })).await;
    let kept = family_exists(&pool, &guest.sid()).await;
    let login = post(&base, "login", Some(&held), json!({ "email": email, "password": PW })).await;
    let ended = !family_exists(&pool, &guest.sid()).await;
    let others = family_exists(&pool, &user.sid()).await && family_exists(&pool, &login.sid()).await;
    cleanup_user(&pool, &user.field("user_id")).await;
    cleanup_user(&pool, &guest.field("user_id")).await;
    assert_eq!((wrong.status, login.status), (401, 200));
    assert!(kept, "a refused sign-in keeps it");
    assert!(ended && others, "only the replaced one ends");
}

/// A client without the refresh grant is a deployment fault: a 503, and the registration rolls back.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_cannot_refresh_mints_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let grantless = insert_client(&pool, &[PASSWORD_GRANT, GUEST_GRANT]).await;
    let base = serve_for(&svc, &grantless, 1000).await;
    let email = email();
    let register = post(&base, "register", None, json!({ "email": email, "password": PW })).await;
    let guest = post(&base, "guest", None, json!({})).await;
    let left = svc.store.password_identity(&email).await.unwrap().is_some();
    delete_client(&pool, &grantless).await;
    assert_eq!((register.status, guest.status), (503, 503));
    assert!(register.cookie.is_empty() && !left);
}

/// Register, login and guest spend the per-IP bucket; refresh spends it only on a failure, and a visit
/// without a cookie never does.
#[tokio::test(flavor = "multi_thread")]
async fn the_routes_share_the_sign_in_bucket() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve_for(&svc, TEST_CLIENT_ID, 3).await;
    let first = register(&pool, &base, &email()).await;
    let mut cookie = first.refresh();
    let mut free = Vec::new();
    for _ in 0..5 {
        let next = post(&base, "refresh", Some(&cookie), json!({})).await;
        free.push(next.status);
        cookie = next.refresh();
        free.push(post(&base, "refresh", None, json!({})).await.status);
    }
    let unknown = store::new_token();
    let failed = post(&base, "refresh", Some(&unknown), json!({})).await.status;
    let failed_out = post(&base, "logout", Some(&unknown), json!({})).await.status;
    let mut empty = Vec::new();
    for (route, cookie, body) in [
        ("login", None, json!({ "email": "a@b.c", "password": "no" })),
        ("register", None, json!({ "email": "a@b.c", "password": "no" })),
        ("guest", None, json!({})),
        ("guest/register", None, json!({})),
        ("refresh", Some(&cookie), json!({})),
        ("logout", Some(&cookie), json!({})),
        ("password", None, json!({})),
    ] {
        let answer = post(&base, route, cookie.map(String::as_str), body).await;
        empty.push((route, answer.status, answer.retry_after, answer.cookie));
    }
    cleanup_user(&pool, &first.field("user_id")).await;
    assert_eq!(free, [200, 401].repeat(5));
    assert_eq!((failed, failed_out), (401, 204));
    for (route, status, retry_after, cookie) in empty {
        assert_eq!((status, retry_after), (429, true), "{route}");
        assert!(cookie.is_empty(), "{route}: a 429 keeps the browser's cookie");
    }
}

/// Everything traced on this thread, at every level.
struct Logs(Arc<Mutex<String>>);

struct Line<'a>(&'a mut String);

impl tracing::field::Visit for Line<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{field}={value:?} "));
    }
}

impl tracing::Subscriber for Logs {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        span.record(&mut Line(&mut self.0.lock().unwrap()));
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        values.record(&mut Line(&mut self.0.lock().unwrap()));
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut Line(&mut self.0.lock().unwrap()));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// What is traced on this thread until the guard drops.
pub(super) fn captured_logs() -> (Arc<Mutex<String>>, impl Sized) {
    let logs = Arc::new(Mutex::new(String::new()));
    let subscriber = tracing::subscriber::set_default(Logs(logs.clone()));
    // With one dispatcher alive, tracing asks the thread that first meets a log line, which may be another
    // test's with no subscriber, and never enables that line here. With two it asks both of these.
    let second = tracing::Dispatch::new(Logs(logs.clone()));
    tracing::callsite::rebuild_interest_cache();
    (logs, (subscriber, second))
}

/// A refresh answers 401 whatever the reason; when the shop's client lost a grant, the log says so.
#[tokio::test]
async fn a_refresh_the_client_cannot_do_is_logged() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let shop_client = insert_client(&pool, &[PASSWORD_GRANT, GUEST_GRANT, REFRESH_TOKEN]).await;
    let base = serve_for(&svc, &shop_client, 1000).await;
    let guest = post(&base, "guest", None, json!({})).await;
    let (logs, subscriber) = captured_logs();
    let unknown = post(&base, "refresh", Some(&store::new_token()), json!({})).await;
    let healthy = logs.lock().unwrap().contains("ACCOUNTS_SHOP_CLIENT_ID");
    sqlx::query("UPDATE accounts.oidc_clients SET grant_types = array_remove(grant_types, $2) WHERE client_id = $1")
        .bind(&shop_client)
        .bind(REFRESH_TOKEN)
        .execute(&pool)
        .await
        .unwrap();
    let refused = post(&base, "refresh", Some(&guest.refresh()), json!({})).await;
    drop(subscriber);
    cleanup_user(&pool, &guest.field("user_id")).await;
    delete_client(&pool, &shop_client).await;
    assert_eq!((unknown.status, refused.status), (401, 401));
    assert!(!healthy, "a client that can refresh is not blamed");
    assert!(logs.lock().unwrap().contains("ACCOUNTS_SHOP_CLIENT_ID"));
}

/// Invariant 1 over one session's life, failures included: no body and no log line holds a refresh
/// token, and no log line the password. The runtime is this one thread, so the server's lines are caught.
#[tokio::test]
async fn no_answer_and_no_log_holds_a_refresh_token() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (logs, subscriber) = captured_logs();
    let (email, password) = (email(), format!("Old-Pw1-{}", suffix()));
    let credentials = json!({ "email": email, "password": password });
    let registered = post(&base, "register", None, credentials.clone()).await;
    let login = post(&base, "login", Some(&registered.refresh()), credentials).await;
    let guest = post(&base, "guest", None, json!({})).await;
    let refreshed = post(&base, "refresh", Some(&login.refresh()), json!({})).await;
    set_used_at_offset(&pool, &login.refresh(), -31.0).await;
    let replay = post(&base, "refresh", Some(&login.refresh()), json!({})).await;
    let out = post(&base, "logout", Some(&guest.refresh()), json!({})).await;
    let new_password = format!("New-Pw1-{}", suffix());
    let body = json!({ "current_password": password, "new_password": new_password });
    let again = post(&base, "login", None, json!({ "email": email, "password": password })).await;
    let changed = request(&base, "password", Some(&again.refresh()), body).bearer_auth(again.field("token"));
    let changed = Answer::read(changed.send().await.unwrap()).await;
    until_counted(&pool, &email).await;
    drop(subscriber);
    forget(&pool, &email).await;
    cleanup_user(&pool, &registered.field("user_id")).await;
    cleanup_user(&pool, &guest.field("user_id")).await;

    let answers = [&registered, &login, &guest, &refreshed, &replay, &out, &again, &changed];
    assert_eq!(answers.map(|a| a.status), [200, 200, 200, 200, 401, 204, 200, 200]);
    let logs = logs.lock().unwrap();
    assert!(
        logs.contains("accounts.refresh_tokens"),
        "the server's lines are caught"
    );
    for secret in [&registered, &login, &guest, &refreshed, &again, &changed].map(Answer::refresh) {
        assert_eq!(secret.len(), 43);
        assert!(!logs.contains(&secret), "a log line holds a refresh token");
        assert!(answers.iter().all(|a| !a.text.contains(&secret)));
    }
    assert!(
        !logs.contains(&password) && !logs.contains(&new_password),
        "a log line holds a password"
    );
}
