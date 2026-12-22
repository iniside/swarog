//! The rule for a chosen password, and the shop route that changes one.

use opsapi::Status;
use serde_json::json;

use super::shop_session::{email, family_exists, post, register, request, serve, serve_for, Answer};
use super::*;
use crate::service_password::check_chosen_password;

const NEW: &str = "Another-1-pass";

async fn change(base: &str, bearer: &str, cookie: Option<&str>, current: &str, new: &str) -> Answer {
    let body = json!({ "current_password": current, "new_password": new });
    let req = request(base, "password", cookie, body).bearer_auth(bearer);
    Answer::read(req.send().await.unwrap()).await
}

async fn sign_in(base: &str, email: &str, password: &str) -> u16 {
    post(base, "login", None, json!({ "email": email, "password": password }))
        .await
        .status
}

/// Stores `password` as an account made before the rule, or an operator, has it.
async fn store_password(svc: &Service, user_id: &str, password: &str) {
    let hash = hash_password(password).unwrap();
    let mut conn = svc.store.pool.acquire().await.unwrap();
    svc.store.set_password_hash_tx(&mut conn, user_id, &hash).await.unwrap();
}

async fn families(pool: &PgPool, user_id: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT id::text FROM accounts.token_families WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[test]
fn a_chosen_password_follows_the_rule() {
    let emails = ["Ann.Smith1@x.io".to_ascii_lowercase()];
    let emails: Vec<&str> = emails.iter().map(String::as_str).collect();
    for good in [PW, "Abcdefghi1", "ŻÓŁĆżółć12", "Ann.Smith1@x.io2"] {
        assert!(check_chosen_password(good, &emails).is_ok(), "{good}");
    }
    let long = format!("Aa1{}", "x".repeat(crate::MAX_PASSWORD_BYTES));
    for bad in [
        "",
        "Abcdefgh1",
        "Żółćżół1",
        "abcdefghi1",
        "ABCDEFGHI1",
        "Abcdefghij",
        "Ann.Smith1@x.io",
        " ANN.smith1@X.io ",
        &long,
    ] {
        let refused = check_chosen_password(bad, &emails).unwrap_err();
        assert_eq!(refused.status, Status::Invalid, "{bad}");
    }
}

/// The operation and the shop route refuse alike, and nothing is made.
#[tokio::test(flavor = "multi_thread")]
async fn registration_refuses_a_weak_password() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let op = svc.register(email.clone(), "password".into(), "Ann".into(), test_client());
    let op = op.await.map(drop).map_err(|e| e.status);
    let route = post(
        &base,
        "register",
        None,
        json!({ "email": email, "password": "password" }),
    )
    .await;
    let made = svc.store.password_identity(&email).await.unwrap().is_some();
    assert_eq!((op, route.status), (Err(Status::Invalid), 400));
    assert!(!made);
}

/// Sign-in never asks the rule: a password older than it and an issued one without a digit work, and each
/// can be changed for one the rule accepts.
#[tokio::test(flavor = "multi_thread")]
async fn a_password_the_rule_would_refuse_still_signs_in() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let user = register(&pool, &base, &email).await.field("user_id");
    let mut statuses = Vec::new();
    for stored in ["pw", "AbcdefghijKlmnopqrst"] {
        store_password(&svc, &user, stored).await;
        let session = post(&base, "login", None, json!({ "email": email, "password": stored })).await;
        let changed = change(&base, &session.field("token"), None, stored, NEW).await;
        statuses.push((session.status, changed.status));
    }
    cleanup_user(&pool, &user).await;
    assert_eq!(statuses, [(200, 200); 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_ends_every_session_and_answers_a_new_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let here = register(&pool, &base, &email).await;
    let user = here.field("user_id");
    let elsewhere = svc.login(email.clone(), PW.into(), test_client()).await.unwrap();
    let browser = svc.store.create_browser_session(&user).await.unwrap().unwrap();

    let changed = change(&base, &here.field("token"), Some(&here.refresh()), PW, NEW).await;
    let left = families(&pool, &user).await;
    let browser_left = svc.store.browser_session(&browser.token).await.unwrap().is_some();
    let mut old_bearers = Vec::new();
    for token in [here.field("token"), elsewhere.token.clone()] {
        old_bearers.push(svc.tokens.verify_access(&token).await.unwrap().is_some());
    }
    let new_bearer = svc.tokens.verify_access(&changed.field("token")).await.unwrap();
    let old_refresh = post(&base, "refresh", Some(&here.refresh()), json!({})).await;
    let new_refresh = post(&base, "refresh", Some(&changed.refresh()), json!({})).await;
    let signed_in = (sign_in(&base, &email, PW).await, sign_in(&base, &email, NEW).await);
    cleanup_user(&pool, &user).await;

    assert_eq!(changed.status, 200, "{}", changed.text);
    assert!(changed
        .cookie
        .contains("HttpOnly; SameSite=Strict; Path=/accounts/session"));
    assert!(!changed.text.contains(&changed.refresh()));
    assert_eq!(left, [changed.sid()]);
    assert!(!browser_left, "the hosted pages' session ends too");
    assert_eq!(old_bearers, [false, false]);
    assert_eq!(new_bearer.map(|c| c.sub), Some(user));
    assert_eq!((old_refresh.status, new_refresh.status), (401, 200));
    assert_eq!(signed_in, (401, 200));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_change_says_why_and_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let here = register(&pool, &base, &email).await;
    let user = here.field("user_id");
    let guest = post(&base, "guest", None, json!({})).await;
    let token = here.field("token");
    let mixed_case = format!("S{}", &email[1..]);
    let body = json!({ "current_password": PW, "new_password": NEW });
    let no_bearer = post(&base, "password", Some(&here.refresh()), body).await;
    let mut answers = vec![("no bearer", 401, no_bearer)];
    for (what, status, bearer, current, new) in [
        ("another bearer", 401, "not-a-token", PW, NEW),
        ("a wrong current password", 403, token.as_str(), "Wrong-pass-1", NEW),
        ("an over-long current password", 403, &token, &"x".repeat(1025), NEW),
        ("a weak new password", 400, &token, PW, "password"),
        ("the email", 400, &token, PW, &mixed_case),
        ("no password to change", 409, &guest.field("token"), PW, NEW),
    ] {
        answers.push((what, status, change(&base, bearer, None, current, new).await));
    }
    sqlx::query("INSERT INTO accounts.suspensions (user_id, suspended_by) VALUES ($1::uuid, 'operator:test')")
        .bind(&user)
        .execute(&pool)
        .await
        .unwrap();
    let suspended = change(&base, &token, None, PW, NEW).await;
    sqlx::query("DELETE FROM accounts.suspensions WHERE user_id = $1::uuid")
        .bind(&user)
        .execute(&pool)
        .await
        .unwrap();
    let kept = family_exists(&pool, &here.sid()).await && family_exists(&pool, &guest.sid()).await;
    let old = sign_in(&base, &email, PW).await;
    cleanup_user(&pool, &user).await;
    cleanup_user(&pool, &guest.field("user_id")).await;

    for (what, status, answer) in answers {
        assert_eq!(answer.status, status, "{what}: {}", answer.text);
        assert!(answer.cookie.is_empty(), "{what}");
    }
    assert_eq!(
        (suspended.status, suspended.field("err").as_str()),
        (401, accountsapi::ACCOUNT_SUSPENDED)
    );
    assert!(kept, "a refused change ends no session");
    assert_eq!(old, 200, "the password is the old one");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_current_password_spends_the_sign_in_bucket() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve_for(&svc, TEST_CLIENT_ID, 3).await;
    let email = email();
    let here = register(&pool, &base, &email).await;
    let token = here.field("token");
    let mut statuses = Vec::new();
    for _ in 0..3 {
        statuses.push(change(&base, &token, None, "Wrong-pass-1", NEW).await.status);
    }
    statuses.push(sign_in(&base, &email, PW).await);
    cleanup_user(&pool, &here.field("user_id")).await;
    assert_eq!(statuses, [403, 403, 429, 429]);
}

/// Any of the account's passwords is the current one, and the change sets them all.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_with_two_sign_in_emails_gets_one_password() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (first, second) = (email(), email());
    let here = register(&pool, &base, &first).await;
    let user = here.field("user_id");
    sqlx::query(
        "INSERT INTO accounts.identities (provider, subject, user_id, secret_hash) \
         VALUES ('password', $1, $2::uuid, $3)",
    )
    .bind(&second)
    .bind(&user)
    .bind(hash_password("Second-pass-1").unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let changed = change(&base, &here.field("token"), None, "Second-pass-1", NEW).await;
    let mut statuses = Vec::new();
    for (email, password) in [(&first, PW), (&second, "Second-pass-1"), (&first, NEW), (&second, NEW)] {
        statuses.push(sign_in(&base, email, password).await);
    }
    cleanup_user(&pool, &user).await;
    assert_eq!(changed.status, 200, "{}", changed.text);
    assert_eq!(statuses, [401, 401, 200, 200]);
}

/// An operator reset that commits after the current password was verified wins: the change is refused and
/// the reset's password stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_never_overwrites_a_reset() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let here = register(&pool, &base, &email).await;
    let user = here.field("user_id");

    let mut reset = pool.begin().await.unwrap();
    let holder = backend_pid(&mut reset).await;
    svc.store.kill_user_families_tx(&mut reset, &user).await.unwrap();
    let issued = hash_password("IssuedByOperator").unwrap();
    svc.store
        .set_password_hash_tx(&mut reset, &user, &issued)
        .await
        .unwrap();
    let waiting = tokio::spawn({
        let (base, token) = (base.clone(), here.field("token"));
        async move { change(&base, &token, None, PW, NEW).await.status }
    });
    let waited = blocked_query(&pool, holder).await.is_some();
    reset.commit().await.unwrap();
    let refused = waiting.await.unwrap();
    let left = families(&pool, &user).await;
    let signed_in = (
        sign_in(&base, &email, NEW).await,
        sign_in(&base, &email, "IssuedByOperator").await,
    );
    cleanup_user(&pool, &user).await;

    assert!(waited, "the change waits for the user row");
    assert_eq!(refused, 403);
    assert!(left.is_empty(), "a refused change mints nothing");
    assert_eq!(signed_in, (401, 200));
}

/// A refresh and a sign-in with the old password that run into a change leave no session beside its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_and_a_sign_in_beside_a_change_leave_no_session() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let here = register(&pool, &base, &email).await;
    let user = here.field("user_id");
    let verified = svc.verify_password(&email, PW.into()).await.unwrap();

    let mut gate = pool.begin().await.unwrap();
    let holder = backend_pid(&mut gate).await;
    assert!(svc.store.lock_user_row_tx(&mut gate, &user).await.unwrap());
    let changing = tokio::spawn({
        let (base, token) = (base.clone(), here.field("token"));
        async move { change(&base, &token, None, PW, NEW).await }
    });
    let waited = blocked_query(&pool, holder).await.is_some();
    let beside = tokio::spawn({
        let (svc, base, cookie) = (svc.clone(), base.clone(), here.refresh());
        async move {
            tokio::join!(
                post(&base, "refresh", Some(&cookie), json!({})),
                svc.issue_password_session(&verified, crate::LoginClient::op(TEST_CLIENT_ID)),
            )
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    gate.commit().await.unwrap();
    let changed = changing.await.unwrap();
    let _ = beside.await.unwrap();
    let left = families(&pool, &user).await;
    let next = post(&base, "refresh", Some(&changed.refresh()), json!({})).await;
    cleanup_user(&pool, &user).await;

    assert!(waited, "the change waits for the user row");
    assert_eq!(changed.status, 200, "{}", changed.text);
    assert_eq!(left, [changed.sid()], "only the change's session is left");
    assert_eq!(next.status, 200);
}

async fn backend_pid(conn: &mut sqlx::PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}
