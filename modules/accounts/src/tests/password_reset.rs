//! A password reset by mail: what a request tells, the mail it writes, and what a token may do, once.

use std::str::FromStr as _;

use accountsapi::{CustomerDetails, CustomerProfile as _};
use serde_json::json;

use super::prune::deliver_prune;
use super::shop_session::{captured_logs, email, post, register, serve, Answer};
use super::*;
use crate::account_mail::{mailable, reset_mail, shop_link};
use crate::store::one_time::{address_digest, Quota, QUOTA, QUOTA_WINDOW_MINUTES};

const NEW: &str = "Another-1-pass";
const MAIL_TOPIC: &str = "mail.send_requested";

pub(super) fn shop() -> url::Url {
    "https://shop.test/kovan/".parse().unwrap()
}

/// The commands written for `email`, oldest first.
pub(super) async fn mails(pool: &PgPool, email: &str) -> Vec<mailevents::SendRequested> {
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = $1 AND payload->>'to' = $2 \
          ORDER BY producer_xid, tie_breaker",
    )
    .bind(MAIL_TOPIC)
    .bind(email)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect()
}

fn token_in(mail: &mailevents::SendRequested) -> String {
    let (_, rest) = mail.body.split_once("https://shop.test/kovan/#/reset?token=").unwrap();
    rest.lines().next().unwrap().to_string()
}

/// Asks for a mail and answers the token it carries.
async fn mailed_token(svc: &Service, email: &str) -> String {
    svc.mail_reset_link(email, &shop()).await.unwrap();
    token_in(mails(&svc.store.pool, email).await.last().expect("a mail was written"))
}

pub(super) async fn tokens_of(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts.one_time_tokens WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The requests counted for `email` in its window.
pub(super) async fn counted(pool: &PgPool, email: &str) -> Option<i32> {
    sqlx::query_scalar("SELECT requests FROM accounts.address_quotas WHERE address_digest = $1")
        .bind(address_digest(email))
        .fetch_optional(pool)
        .await
        .unwrap()
}

pub(super) async fn forget(pool: &PgPool, email: &str) {
    sqlx::query("DELETE FROM accounts.address_quotas WHERE address_digest = $1")
        .bind(address_digest(email))
        .execute(pool)
        .await
        .unwrap();
    asyncevents::testing::cleanup_events(pool, "to", email).await.unwrap();
}

pub(super) async fn forget_quota(pool: &PgPool, quota: &Quota) {
    sqlx::query("DELETE FROM accounts.address_quotas WHERE address_digest = $1")
        .bind(&quota.key)
        .execute(pool)
        .await
        .unwrap();
}

pub(super) async fn clean(pool: &PgPool, user_id: &str, email: &str) {
    cleanup_user(pool, user_id).await;
    forget_quota(pool, &Quota::of_account(user_id)).await;
    forget(pool, email).await;
}

pub(super) async fn suspend(pool: &PgPool, user_id: &str) {
    sqlx::query("INSERT INTO accounts.suspensions (user_id, suspended_by) VALUES ($1::uuid, 'operator:test')")
        .bind(user_id)
        .execute(pool)
        .await
        .unwrap();
}

pub(super) async fn ask(base: &str, email: &str) -> Answer {
    post(base, "password/reset-request", None, json!({ "email": email })).await
}

pub(super) async fn complete(base: &str, token: &str, password: &str) -> Answer {
    let body = json!({ "token": token, "new_password": password });
    post(base, "password/reset", None, body).await
}

pub(super) async fn sign_in(base: &str, email: &str, password: &str) -> u16 {
    post(base, "login", None, json!({ "email": email, "password": password }))
        .await
        .status
}

async fn sessions(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts.token_families WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Polls until the task behind a request has counted `email`, whose commit carries all its writes.
pub(super) async fn until_counted(pool: &PgPool, email: &str) {
    for _ in 0..2000 {
        if counted(pool, email).await.is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the request was never worked on");
}

/// The transaction that holds `user`'s row, and its backend's pid.
pub(super) async fn hold_user(svc: &Service, user: &str) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    let mut gate = svc.store.pool.begin().await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    assert!(svc.store.lock_user_row_tx(&mut gate, user).await.unwrap());
    (gate, pid)
}

/// Waits until `n` backends wait, directly or behind each other, for the transaction of `holder`.
pub(super) async fn until_waiting(pool: &PgPool, holder: i32, n: i64) {
    for _ in 0..4000 {
        let waiting: i64 = sqlx::query_scalar(
            "WITH RECURSIVE w(pid) AS ( \
                 SELECT $1::int UNION \
                 SELECT a.pid FROM pg_stat_activity a JOIN w ON w.pid = ANY(pg_blocking_pids(a.pid)) \
                  WHERE a.datname = current_database()) \
             SELECT count(*) - 1 FROM w",
        )
        .bind(holder)
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{n} calls never waited for the user row");
}

#[test]
fn the_link_is_a_hash_route_and_the_mail_fits_the_command() {
    let token = store::new_token();
    let link = shop_link(&shop(), "reset", &token);
    assert_eq!(link, format!("https://shop.test/kovan/#/reset?token={token}"));
    let long: url::Url = format!("https://shop.test/{}/", "a".repeat(1000)).parse().unwrap();
    for (language, word) in [("pl", "hasło"), ("en", "password"), ("", "password")] {
        for shop in [&shop(), &long] {
            let mail = reset_mail(shop, language, &token);
            assert!(mail.body.contains(&shop_link(shop, "reset", &token)));
            assert!(
                mail.subject.contains(word) && mail.body.contains("30 min"),
                "{language}"
            );
            assert!(mail.subject.len() <= mailevents::MAX_SUBJECT_BYTES);
            assert!(!mail.subject.chars().any(char::is_control));
            assert!(mail.body.len() <= mailevents::MAX_BODY_BYTES);
            assert!(mail.kind.len() <= mailevents::MAX_KIND_BYTES);
        }
    }
}

/// `mail` drops a command whose recipient its parser refuses, so what we call mailable must parse there.
#[test]
fn every_mailable_address_parses_as_a_recipient() {
    let (local, label) = ("l".repeat(64), "d".repeat(63));
    for good in [
        "ann@shop.test",
        "o'brien+kovan!#$%&*-/=?^_`{|}~@x.io",
        "żaneta@żółw.pl",
        "a@localhost",
        &format!("{local}@{label}.{label}.io"),
    ] {
        assert!(mailable(good), "{good}");
    }
    for bad in [
        "ann",
        "a@x..io",
        "a b@x.io",
        "a\n@x.io",
        "€@x.io",
        "a@xͺy.io",
        "a@１.２.３.４",
        &format!("l{local}@x.io"),
        &format!("a@d{label}.io"),
        &format!("a@{}io", format!("{label}.").repeat(4)),
    ] {
        assert!(!mailable(bad), "{bad:?}");
    }
    for c in (0..=0x2_ffff).filter_map(char::from_u32) {
        for address in [format!("a{c}b@x.io"), format!("a@x{c}y.io")] {
            assert!(
                !mailable(&address) || lettre::Address::from_str(&address).is_ok(),
                "mail refuses {address:?}"
            );
        }
    }
    assert!(lettre::Address::from_str(&format!("{local}@{label}.{label}.io")).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_mails_a_link_in_the_profiles_language() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await.field("user_id");
    let details = CustomerDetails {
        language: "pl".into(),
        ..Default::default()
    };
    let saved = svc.update_customer_profile(Identity::user(&user), Some(details)).await;
    let asked = ask(&base, &format!(" {} ", email.to_uppercase())).await;
    until_counted(&pool, &email).await;
    let first = mails(&pool, &email).await;
    let token = token_in(&first[0]);
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT token_digest FROM accounts.one_time_tokens WHERE user_id = $1::uuid")
            .bind(&user)
            .fetch_one(&pool)
            .await
            .unwrap();
    mailed_token(&svc, &email).await;
    let both = mails(&pool, &email).await;
    clean(&pool, &user, &email).await;

    assert!(saved.is_ok());
    assert_eq!((asked.status, asked.text.as_str()), (202, ""));
    assert_eq!(first.len(), 1);
    assert_eq!(
        (first[0].kind.as_str(), first[0].subject.as_str()),
        ("password-reset", "Nowe hasło do sklepu")
    );
    assert_eq!(token.len(), 43);
    assert_ne!(stored, token.as_bytes(), "only a digest is stored");
    assert_ne!(both[0].idempotency_key, both[1].idempotency_key);
    assert!(!both[0].idempotency_key.contains(&token));
    assert!(both[0].idempotency_key.len() <= mailevents::MAX_IDEMPOTENCY_KEY_BYTES);
}

/// Invariant 3: whoever the address belongs to, the answer is the same and the address is counted, and only
/// the account that signs in with it and a password is written to.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_answers_alike_and_mails_only_a_live_password_account() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let [real, unknown, guests, providers, suspended, limited] = [(); 6].map(|()| email());
    let user = register(&pool, &base, &real).await.field("user_id");
    let guest = post(&base, "guest", None, json!({})).await.field("user_id");
    let provider_only = post(&base, "guest", None, json!({})).await.field("user_id");
    sqlx::query("UPDATE accounts.identities SET provider = 'google', secret_hash = NULL WHERE user_id = $1::uuid")
        .bind(&provider_only)
        .execute(&pool)
        .await
        .unwrap();
    for (uid, address) in [(&guest, &guests), (&provider_only, &providers)] {
        let details = CustomerDetails {
            contact_email: address.clone(),
            ..Default::default()
        };
        svc.update_customer_profile(Identity::user(uid), Some(details))
            .await
            .unwrap();
    }
    let barred = register(&pool, &base, &suspended).await.field("user_id");
    suspend(&pool, &barred).await;
    let spent = register(&pool, &base, &limited).await.field("user_id");
    for _ in 0..QUOTA {
        svc.mail_reset_link(&limited, &shop()).await.unwrap();
    }

    let mut answers = Vec::new();
    for address in [&real, &unknown, &guests, &providers, &suspended, &limited] {
        answers.push(ask(&base, address).await);
        until_counted(&pool, address).await;
        // Through the service too, which ends only when the work has: nothing is still to come.
        svc.mail_reset_link(address, &shop()).await.unwrap();
    }
    let mut written = Vec::new();
    for address in [&real, &unknown, &guests, &providers, &suspended, &limited] {
        written.push((mails(&pool, address).await.len(), counted(&pool, address).await));
        forget(&pool, address).await;
    }
    let mut tokens = Vec::new();
    for uid in [&user, &guest, &provider_only, &barred, &spent] {
        tokens.push(tokens_of(&pool, uid).await);
        cleanup_user(&pool, uid).await;
    }

    for answer in answers {
        assert_eq!((answer.status, answer.text.as_str()), (202, ""));
        assert!(answer.cookie.is_empty());
    }
    let full = QUOTA as usize;
    assert_eq!(
        written,
        [
            (2, Some(2)),
            (0, Some(2)),
            (0, Some(2)),
            (0, Some(2)),
            (0, Some(2)),
            (full, Some(QUOTA))
        ]
    );
    assert_eq!(tokens, [1, 0, 0, 0, 1]);
}

/// The answer waits for nothing an account causes: it arrives while the work of its own request is stuck on
/// that account's locked row.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_answered_before_its_work_is_done() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await.field("user_id");
    let (gate, pid) = hold_user(&svc, &user).await;
    let answer = ask(&base, &email).await;
    until_waiting(&pool, pid, 1).await;
    let during = (mails(&pool, &email).await.len(), counted(&pool, &email).await);
    gate.commit().await.unwrap();
    until_counted(&pool, &email).await;
    let after = mails(&pool, &email).await.len();
    clean(&pool, &user, &email).await;
    assert_eq!(answer.status, 202);
    assert_eq!((during, after), ((0, None), 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mail_that_cannot_be_written_leaves_no_token_and_no_count() {
    let Some(pool) = test_pool().await else { return };
    let svc = wired_with_failing_bus(&pool).await;
    let (_ctx, working) = wired(&pool).await;
    let email = email();
    let session = working.register(email.clone(), PW.into(), "Ann".into(), test_client());
    let user = session.await.unwrap().user_id;
    let failed = svc.mail_reset_link(&email, &shop()).await.is_err();
    let left = (tokens_of(&pool, &user).await, counted(&pool, &email).await);
    clean(&pool, &user, &email).await;
    assert!(failed);
    assert_eq!(left, (0, None));
}

/// Two requests at once cannot both take the last place, and a spent quota keeps the newest link working until
/// a new window opens.
#[tokio::test(flavor = "multi_thread")]
async fn the_limit_holds_for_requests_at_once_and_ends_with_its_window() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await.field("user_id");
    let shop = shop();
    let asks = (0..8).map(|_| svc.mail_reset_link(&email, &shop));
    let all_ran = futures::future::join_all(asks).await.iter().all(Result::is_ok);
    let at_once = (mails(&pool, &email).await.len(), counted(&pool, &email).await);
    sqlx::query(
        "UPDATE accounts.address_quotas SET window_started_at = now() - make_interval(mins => $2) \
          WHERE address_digest = $1",
    )
    .bind(address_digest(&email))
    .bind(QUOTA_WINDOW_MINUTES)
    .execute(&pool)
    .await
    .unwrap();
    let next = mailed_token(&svc, &email).await;
    let later = (mails(&pool, &email).await.len(), counted(&pool, &email).await);
    for _ in 0..QUOTA {
        svc.mail_reset_link(&email, &shop).await.unwrap();
    }
    let newest = token_in(mails(&pool, &email).await.last().unwrap());
    let used = complete(&base, &newest, NEW).await.status;
    clean(&pool, &user, &email).await;

    let full = QUOTA as usize;
    assert!(all_ran);
    assert_eq!(at_once, (full, Some(QUOTA)));
    assert_eq!(later, (full + 1, Some(1)));
    assert_ne!(next, newest);
    assert_eq!(used, 204, "a refused request ends no token");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_sets_the_password_once_and_signs_nobody_in() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let here = register(&pool, &base, &email).await;
    let user = here.field("user_id");
    let browser = svc.store.create_browser_session(&user).await.unwrap().unwrap();
    let token = mailed_token(&svc, &email).await;

    let weak = complete(&base, &token, "password").await;
    let own_email = complete(&base, &token, &format!("S{}", &email[1..])).await;
    let kept = sessions(&pool, &user).await;
    let done = complete(&base, &token, NEW).await;
    let again = complete(&base, &token, "Third-pass-1").await;
    let ended = (
        sessions(&pool, &user).await,
        svc.store.browser_session(&browser.token).await.unwrap().is_some(),
        svc.tokens.verify_access(&here.field("token")).await.unwrap().is_some(),
        post(&base, "refresh", Some(&here.refresh()), json!({})).await.status,
    );
    let signs_in = (sign_in(&base, &email, PW).await, sign_in(&base, &email, NEW).await);
    let profile = svc.customer_profile(Identity::user(&user)).await.unwrap();
    clean(&pool, &user, &email).await;

    assert_eq!((weak.status, own_email.status, kept), (400, 400, 1));
    assert_eq!((done.status, done.text.as_str(), done.cookie.as_str()), (204, "", ""));
    assert_eq!(again.status, 404);
    assert_eq!(ended, (0, false, false, 401));
    assert_eq!(signs_in, (401, 200));
    assert!(profile.contact_email == email && profile.contact_email_verified_at.is_some());
}

/// Invariant 2, each way a token dies, with one answer for them all.
#[tokio::test(flavor = "multi_thread")]
async fn a_dead_token_sets_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let mut dead = vec![
        ("malformed", complete(&base, "x", NEW).await),
        ("unknown", complete(&base, &store::new_token(), NEW).await),
    ];
    let mut unchanged = Vec::new();
    for what in [
        "expired",
        "replaced",
        "of another purpose",
        "suspended",
        "after a change",
        "after an operator",
    ] {
        let email = email();
        let here = register(&pool, &base, &email).await;
        let user = here.field("user_id");
        let token = mailed_token(&svc, &email).await;
        let update = match what {
            "expired" => "UPDATE accounts.one_time_tokens SET expires_at = now() WHERE user_id = $1::uuid",
            "of another purpose" => {
                "UPDATE accounts.one_time_tokens SET purpose = 'email_verification' WHERE user_id = $1::uuid"
            }
            _ => "SELECT $1::uuid",
        };
        sqlx::query(update).bind(&user).execute(&pool).await.unwrap();
        let mut password = PW.to_string();
        match what {
            "replaced" => drop(mailed_token(&svc, &email).await),
            "suspended" => suspend(&pool, &user).await,
            "after a change" => {
                password = "Changed-pass-1".into();
                let client = crate::LoginClient::op(TEST_CLIENT_ID);
                svc.change_password(&user, PW.into(), password.clone(), client)
                    .await
                    .unwrap();
            }
            "after an operator" => match svc.reset_password(&user).await.unwrap() {
                crate::PasswordReset::Reset { password: issued, .. } => password = issued,
                _ => panic!("the operator reset a password account"),
            },
            _ => {}
        }
        dead.push((what, complete(&base, &token, NEW).await));
        unchanged.push((what, svc.verify_password(&email, password).await.is_ok()));
        clean(&pool, &user, &email).await;
    }
    let first = dead[0].1.text.clone();
    for (what, answer) in dead {
        assert_eq!((answer.status, &answer.text), (404, &first), "{what}");
    }
    for (what, kept) in unchanged {
        assert!(kept, "{what}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_completions_at_once_spend_a_token_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await.field("user_id");
    let token = mailed_token(&svc, &email).await;
    let (gate, pid) = hold_user(&svc, &user).await;
    let both = tokio::spawn({
        let (base, token) = (base.clone(), token.clone());
        async move {
            tokio::join!(
                complete(&base, &token, "First-pass-1"),
                complete(&base, &token, "Second-pass-1")
            )
        }
    });
    until_waiting(&pool, pid, 2).await;
    gate.commit().await.unwrap();
    let (first, second) = both.await.unwrap();
    let signs_in = (
        sign_in(&base, &email, "First-pass-1").await,
        sign_in(&base, &email, "Second-pass-1").await,
    );
    clean(&pool, &user, &email).await;
    let expected = match (first.status, second.status) {
        (204, 404) => (200, 401),
        (404, 204) => (401, 200),
        other => panic!("one completion wins: {other:?}"),
    };
    assert_eq!(signs_in, expected);
}

/// A sign-in, a refresh and an operator reset that meet a completion leave no session of the old password
/// and one password that works.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_beside_a_completion_outlives_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let here = register(&pool, &base, &email).await;
    let user = here.field("user_id");
    let token = mailed_token(&svc, &email).await;
    let verified = svc.verify_password(&email, PW.into()).await.unwrap();
    let (gate, pid) = hold_user(&svc, &user).await;
    let completing = tokio::spawn({
        let (base, token) = (base.clone(), token.clone());
        async move { complete(&base, &token, NEW).await.status }
    });
    until_waiting(&pool, pid, 1).await;
    let beside = tokio::spawn({
        let (svc, base, cookie) = (svc.clone(), base.clone(), here.refresh());
        async move {
            tokio::join!(
                post(&base, "refresh", Some(&cookie), json!({})),
                svc.issue_password_session(&verified, crate::LoginClient::op(TEST_CLIENT_ID)),
            )
        }
    });
    until_waiting(&pool, pid, 3).await;
    gate.commit().await.unwrap();
    let completed = completing.await.unwrap();
    let _ = beside.await.unwrap();
    let left = sessions(&pool, &user).await;
    let signs_in = sign_in(&base, &email, NEW).await;

    let token = mailed_token(&svc, &email).await;
    let (gate, pid) = hold_user(&svc, &user).await;
    let both = tokio::spawn({
        let (svc, base) = (svc.clone(), base.clone());
        async move {
            let operator = svc.reset_password(&user);
            let (mine, operator) = tokio::join!(complete(&base, &token, "Fourth-pass-1"), operator);
            (user, mine.status, operator)
        }
    });
    until_waiting(&pool, pid, 2).await;
    gate.commit().await.unwrap();
    let (user, mine, operator) = both.await.unwrap();
    let Ok(crate::PasswordReset::Reset { password: issued, .. }) = operator else {
        panic!("the operator's reset is never refused");
    };
    let issued = sign_in(&base, &email, &issued).await;
    let chosen = sign_in(&base, &email, "Fourth-pass-1").await;
    clean(&pool, &user, &email).await;

    assert_eq!((completed, left, signs_in), (204, 0, 200));
    assert!(mine == 204 || mine == 404, "{mine}");
    assert_eq!(
        (issued, chosen),
        (200, 401),
        "the operator's password stands either way"
    );
}

/// Invariant 5, also for a completion already past its first look at the token.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_beside_a_completion_leaves_no_account_and_no_token() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await.field("user_id");
    let token = mailed_token(&svc, &email).await;
    let (mut gate, pid) = hold_user(&svc, &user).await;
    let completing = tokio::spawn({
        let base = base.clone();
        async move { complete(&base, &token, NEW).await.status }
    });
    until_waiting(&pool, pid, 1).await;
    let deleted = svc.store.delete_user_tx(&mut gate, &user).await.unwrap();
    gate.commit().await.unwrap();
    let completed = completing.await.unwrap();
    let left = tokens_of(&pool, &user).await;
    clean(&pool, &user, &email).await;
    assert!(deleted);
    assert_eq!((completed, left), (404, 0));
}

/// The contact email is the older of two sign-in emails: a mail to the other one proves nothing about it.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_contact_email_is_verified() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (email, other) = (email(), email());
    let user = register(&pool, &base, &email).await.field("user_id");
    sqlx::query(
        "INSERT INTO accounts.identities (provider, subject, user_id, secret_hash, created_at) \
         SELECT provider, $2, user_id, secret_hash, now() + interval '1 minute' \
           FROM accounts.identities WHERE user_id = $1::uuid",
    )
    .bind(&user)
    .bind(&other)
    .execute(&pool)
    .await
    .unwrap();
    let token = mailed_token(&svc, &other).await;
    let done = complete(&base, &token, NEW).await.status;
    let profile = svc.customer_profile(Identity::user(&user)).await.unwrap();
    let signs_in = sign_in(&base, &email, NEW).await;
    clean(&pool, &user, &email).await;
    forget(&pool, &other).await;
    assert_eq!((done, signs_in), (204, 200));
    assert!(profile.contact_email == email && profile.contact_email_verified_at.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_session_prune_removes_old_tokens_and_quotas() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (old, live) = (email(), email());
    let old_user = register(&pool, &base, &old).await.field("user_id");
    let live_user = register(&pool, &base, &live).await.field("user_id");
    for address in [&old, &live] {
        svc.mail_reset_link(address, &shop()).await.unwrap();
    }
    sqlx::query("UPDATE accounts.one_time_tokens SET expires_at = now() WHERE user_id = $1::uuid")
        .bind(&old_user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE accounts.address_quotas SET window_started_at = now() - interval '1 day' WHERE address_digest = $1",
    )
    .bind(address_digest(&old))
    .execute(&pool)
    .await
    .unwrap();
    let handler = PruneHandler { svc: svc.clone() };
    deliver_prune(&pool, &handler, PRUNE_SCHEDULE_NAME).await;
    let mut left = Vec::new();
    for (user, address) in [(&old_user, &old), (&live_user, &live)] {
        left.push((tokens_of(&pool, user).await, counted(&pool, address).await));
        clean(&pool, user, address).await;
    }
    assert_eq!(left, [(0, None), (1, Some(1))]);
}

/// The runtime is this one thread, so the lines of the server and of its task are caught.
#[tokio::test]
async fn no_log_line_holds_a_token_an_address_or_a_password() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (email, password) = (email(), format!("New-Pw1-{}", suffix()));
    let user = register(&pool, &base, &email).await.field("user_id");
    let (logs, subscriber) = captured_logs();
    ask(&base, &email).await;
    until_counted(&pool, &email).await;
    let token = token_in(&mails(&pool, &email).await[0]);
    let done = complete(&base, &token, &password).await.status;
    let again = complete(&base, &token, &password).await.status;
    drop(subscriber);
    clean(&pool, &user, &email).await;
    let logs = logs.lock().unwrap();
    assert_eq!((done, again), (204, 404));
    assert!(
        logs.contains("accounts.one_time_tokens"),
        "the server's lines are caught"
    );
    for secret in [&token, &email, &password] {
        assert!(!logs.contains(secret.as_str()));
    }
}
