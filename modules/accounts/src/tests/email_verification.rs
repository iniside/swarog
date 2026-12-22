//! The contact email's verification by mail: when a mail is written, and what its token may do, once.

use accountsapi::{CustomerDetails, CustomerProfile as _};
use serde_json::json;

use super::password_reset::{
    ask, clean, complete, counted, forget, hold_user, mails, shop, sign_in, suspend, tokens_of, until_counted,
    until_waiting,
};
use super::shop_session::{captured_logs, email, post, register, request, serve, test_quota, Answer};
use super::*;
use crate::account_mail::{shop_link, unread_mails, verification_mail};
use crate::store::one_time::{Purpose, QUOTA};

const NEW: &str = "Another-1-pass";

pub(super) fn token_in(mail: &mailevents::SendRequested) -> String {
    let (_, rest) = mail.body.split_once("https://shop.test/kovan/#/verify?token=").unwrap();
    rest.lines().next().unwrap().to_string()
}

/// One counted request of `user`, worked on to its end.
async fn send_link(svc: &Service, user: &str) -> Result<(), opsapi::Error> {
    let request = svc
        .count_verification_request(user)
        .await?
        .expect("the account has requests left");
    svc.mail_verification_link(&request, &shop(), &test_quota()).await
}

/// Asks for a mail as `user` and answers the token `email` gets.
async fn mailed_token(svc: &Service, user: &str, email: &str) -> String {
    send_link(svc, user).await.unwrap();
    token_in(mails(&svc.store.pool, email).await.last().expect("a mail was written"))
}

pub(super) async fn request_mail(base: &str, bearer: &str) -> Answer {
    let req = request(base, "email/verification-request", None, json!({})).bearer_auth(bearer);
    Answer::read(req.send().await.unwrap()).await
}

pub(super) async fn verify(base: &str, token: &str) -> Answer {
    post(base, "email/verification", None, json!({ "token": token })).await
}

async fn verified(svc: &Service, user: &str) -> bool {
    let profile = svc.customer_profile(Identity::user(user)).await.unwrap();
    profile.contact_email_verified_at.is_some()
}

pub(super) async fn set_contact(svc: &Service, user: &str, email: &str) {
    let details = CustomerDetails {
        contact_email: email.into(),
        language: "pl".into(),
        ..Default::default()
    };
    svc.update_customer_profile(Identity::user(user), Some(details))
        .await
        .unwrap();
}

#[test]
fn the_mail_fits_the_command_and_says_what_ends_its_link() {
    let token = store::new_token();
    let long: url::Url = format!("https://shop.test/{}/", "a".repeat(1000)).parse().unwrap();
    for (language, subject, ends) in [
        ("pl", "Potwierdź adres e-mail", "zmiana hasła"),
        ("en", "Confirm your email address", "change of the password"),
        ("", "Confirm your email address", "change of the password"),
    ] {
        for shop in [&shop(), &long] {
            let mail = verification_mail(shop, language, &token);
            assert_eq!((mail.kind, mail.subject.as_str()), ("email-verification", subject));
            assert!(mail.body.contains(&format!("{}\n", shop_link(shop, "verify", &token))));
            assert!(mail.body.contains("24") && mail.body.contains(ends), "{language}");
            assert!(mail.body.len() <= mailevents::MAX_BODY_BYTES);
            assert!(mail.kind.len() <= mailevents::MAX_KIND_BYTES);
        }
    }
}

/// The route's registration answers while its mail is stuck on the address's locked quota, and the same
/// operation of another host writes no mail.
#[tokio::test(flavor = "multi_thread")]
async fn the_shops_registration_mails_a_link_and_does_not_wait_for_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (email, elsewhere) = (email(), email());
    let mut gate = pool.begin().await.unwrap();
    let held = svc
        .store
        .admit_mail_tx(&mut gate, Purpose::EmailVerification, &email)
        .await;
    assert!(held.unwrap().is_some());
    let body = json!({ "email": email, "password": PW });
    let answer = post(&base, "register", None, body).await;
    let before = mails(&pool, &email).await.len();
    gate.rollback().await.unwrap();
    until_counted(&pool, &email).await;
    let written = mails(&pool, &email).await;
    let user = answer.field("user_id");
    let lives: i32 = sqlx::query_scalar(
        "SELECT extract(epoch FROM expires_at - created_at)::int FROM accounts.one_time_tokens \
          WHERE user_id = $1::uuid AND purpose = 'email_verification'",
    )
    .bind(&user)
    .fetch_one(&pool)
    .await
    .unwrap();
    let was = verified(&svc, &user).await;
    let done = verify(&base, &token_in(&written[0])).await;
    let is = verified(&svc, &user).await;
    clean(&pool, &user, &email).await;

    let session = svc.register(elsewhere.clone(), PW.into(), "Ann".into(), test_client());
    let other = session.await.unwrap().user_id;
    let silent = (mails(&pool, &elsewhere).await.len(), counted(&pool, &elsewhere).await);
    clean(&pool, &other, &elsewhere).await;

    assert_eq!((answer.status, before, written.len()), (200, 0, 1));
    assert_eq!(lives, 24 * 3600);
    assert_eq!((done.status, done.text.as_str(), done.cookie.as_str()), (204, "", ""));
    assert!(!was && is);
    assert_eq!(silent, (0, None));
}

/// A registration stands when its mail cannot be written: the address has no quota left, or `mail` would
/// refuse it.
#[tokio::test(flavor = "multi_thread")]
async fn a_registration_without_a_mail_succeeds() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let limited = email();
    for _ in 0..QUOTA {
        svc.mail_reset_link(&limited, &shop()).await.unwrap();
    }
    let mut seen = Vec::new();
    for address in [limited, format!("€{}", email())] {
        let body = json!({ "email": address, "password": PW });
        let answer = post(&base, "register", None, body).await;
        let user = answer.field("user_id");
        // Ends only when the work has, as the task's own run does.
        let again = send_link(&svc, &user).await.is_ok();
        let written = (mails(&pool, &address).await.len(), tokens_of(&pool, &user).await);
        clean(&pool, &user, &address).await;
        seen.push((answer.status, again, written));
    }
    assert_eq!(seen, [(200, true, (0, 0)), (200, false, (0, 0))]);
}

/// A guest proves who reads a mailbox and no more: the address signs nobody in, resets nothing, and answers
/// alike when another account signs in with it, whose own profile stays as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_verifies_a_contact_email_that_stays_only_that() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (free, taken) = (email(), email());
    let owner = register(&pool, &base, &taken).await.field("user_id");
    let mut seen = Vec::new();
    for address in [&free, &taken] {
        let guest = post(&base, "guest", None, json!({})).await;
        let user = guest.field("user_id");
        set_contact(&svc, &user, address).await;
        let asked = request_mail(&base, &guest.field("token")).await;
        until_counted(&pool, address).await;
        let written = mails(&pool, address).await;
        let done = verify(&base, &token_in(&written[0])).await;
        let again = request_mail(&base, &guest.field("token")).await;
        let profile = svc.customer_profile(Identity::user(&user)).await.unwrap();
        let identity = svc.store.password_identity(address).await.unwrap().is_some();
        seen.push((
            (asked.status, asked.text, written.len(), written[0].subject.clone()),
            (done.status, done.text, again.status),
            (
                profile.contact_email_read_only,
                profile.contact_email_verified_at.is_some(),
            ),
        ));
        assert_eq!(identity, address == &taken, "no sign-in email is made");
        cleanup_user(&pool, &user).await;
    }
    let guest_signs_in = sign_in(&base, &free, PW).await;
    svc.mail_reset_link(&free, &shop()).await.unwrap();
    let resets = mails(&pool, &free).await.len() - 1;
    let untouched = !verified(&svc, &owner).await;
    forget(&pool, &free).await;
    clean(&pool, &owner, &taken).await;

    assert_eq!(seen[0], seen[1]);
    let subject = "Potwierdź adres e-mail".to_string();
    assert_eq!(seen[0].0, (202, String::new(), 1, subject));
    assert_eq!(seen[0].1, (204, String::new(), 409));
    assert_eq!(seen[0].2, (false, true));
    assert_eq!((guest_signs_in, resets), (401, 0));
    assert!(untouched);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_needs_a_session_and_an_address() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let guest = post(&base, "guest", None, json!({})).await;
    let user = guest.field("user_id");
    let cookie_only = post(&base, "email/verification-request", Some(&guest.refresh()), json!({})).await;
    let forged = request_mail(&base, "x").await;
    let empty = request_mail(&base, &guest.field("token")).await;
    cleanup_user(&pool, &user).await;
    assert_eq!((cookie_only.status, forged.status, empty.status), (401, 401, 400));
}

/// Invariant 2, each way a token dies, with one answer for them all.
#[tokio::test(flavor = "multi_thread")]
async fn a_dead_token_verifies_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let mut dead = vec![
        ("malformed", verify(&base, "x").await),
        ("unknown", verify(&base, &store::new_token()).await),
    ];
    let mut wrongly = Vec::new();
    for what in [
        "expired",
        "replaced",
        "of a reset",
        "suspended",
        "after a password change",
        "after an operator",
    ] {
        let email = email();
        let user = register(&pool, &base, &email).await.field("user_id");
        let mut token = mailed_token(&svc, &user, &email).await;
        match what {
            "expired" => {
                sqlx::query("UPDATE accounts.one_time_tokens SET expires_at = now() WHERE user_id = $1::uuid")
                    .bind(&user)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "replaced" => drop(mailed_token(&svc, &user, &email).await),
            "of a reset" => {
                svc.mail_reset_link(&email, &shop()).await.unwrap();
                let all = mails(&pool, &email).await;
                let (_, rest) = all.last().unwrap().body.split_once("#/reset?token=").unwrap();
                token = rest.lines().next().unwrap().to_string();
            }
            "suspended" => suspend(&pool, &user).await,
            "after a password change" => {
                let client = crate::LoginClient::op(TEST_CLIENT_ID);
                svc.change_password(&user, PW.into(), NEW.into(), client).await.unwrap();
            }
            _ => drop(svc.reset_password(&user).await.unwrap()),
        }
        dead.push((what, verify(&base, &token).await));
        if verified(&svc, &user).await {
            wrongly.push(what);
        }
        clean(&pool, &user, &email).await;
    }
    let first = dead[0].1.text.clone();
    for (what, answer) in dead {
        assert_eq!((answer.status, &answer.text), (404, &first), "{what}");
    }
    assert!(wrongly.is_empty(), "{wrongly:?}");
}

/// A token is for the address it was mailed to: changed before the completion, or while it waits for the user
/// row, the new address stays unverified. A spent token is dead like the others.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_does_not_verify_an_address_set_later() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (old, new, last) = (email(), email(), email());
    let user = post(&base, "guest", None, json!({})).await.field("user_id");
    set_contact(&svc, &user, &old).await;
    let token = mailed_token(&svc, &user, &old).await;
    set_contact(&svc, &user, &new).await;
    let later = (verify(&base, &token).await, verified(&svc, &user).await);

    let token = mailed_token(&svc, &user, &new).await;
    let (mut gate, pid) = hold_user(&svc, &user).await;
    let completing = tokio::spawn({
        let (base, token) = (base.clone(), token.clone());
        async move { verify(&base, &token).await }
    });
    until_waiting(&pool, pid, 1).await;
    let details = CustomerDetails {
        contact_email: last.clone(),
        ..Default::default()
    };
    svc.store.save_customer_tx(&mut gate, &user, &details).await.unwrap();
    gate.commit().await.unwrap();
    let beside = (completing.await.unwrap(), verified(&svc, &user).await);

    let token = mailed_token(&svc, &user, &last).await;
    let (first, second) = tokio::join!(verify(&base, &token), verify(&base, &token));
    let after = verified(&svc, &user).await;
    for address in [&old, &new] {
        forget(&pool, address).await;
    }
    clean(&pool, &user, &last).await;

    assert_eq!((later.0.status, later.1), (404, false));
    assert_eq!((beside.0.status, beside.1), (404, false));
    let mut once = [first.status, second.status];
    once.sort_unstable();
    assert_eq!((once, after), ([204, 404], true));
    assert_eq!(later.0.text, beside.0.text);
}

/// An address changed while its mail waits for the user row gets none, and is not counted.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_changed_meanwhile_gets_no_mail() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (old, new) = (email(), email());
    let user = post(&base, "guest", None, json!({})).await.field("user_id");
    set_contact(&svc, &user, &old).await;
    let (mut gate, pid) = hold_user(&svc, &user).await;
    let mailing = tokio::spawn({
        let (svc, user) = (svc.clone(), user.clone());
        async move { send_link(&svc, &user).await.is_ok() }
    });
    until_waiting(&pool, pid, 1).await;
    let details = CustomerDetails {
        contact_email: new.clone(),
        ..Default::default()
    };
    svc.store.save_customer_tx(&mut gate, &user, &details).await.unwrap();
    gate.commit().await.unwrap();
    let ran = mailing.await.unwrap();
    let left = (
        mails(&pool, &old).await.len() + mails(&pool, &new).await.len(),
        counted(&pool, &old).await,
        tokens_of(&pool, &user).await,
    );
    clean(&pool, &user, &old).await;
    assert!(ran);
    assert_eq!(left, (0, None, 0));
}

/// Every account that names an address shares its limit with the resets, a verification never takes the last
/// place, and the page is not told that it sent nothing.
#[tokio::test(flavor = "multi_thread")]
async fn verifications_share_the_limit_and_leave_the_owner_a_reset() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let address = email();
    let owner = register(&pool, &base, &address).await.field("user_id");
    let mut guests = Vec::new();
    for _ in 0..QUOTA + 1 {
        let guest = post(&base, "guest", None, json!({})).await;
        set_contact(&svc, &guest.field("user_id"), &address).await;
        guests.push(guest);
    }
    let asks = guests.iter().map(|g| g.field("user_id")).map(|user| {
        let svc = svc.clone();
        async move { send_link(&svc, &user).await.is_ok() }
    });
    let all_ran = futures::future::join_all(asks).await.into_iter().all(|ok| ok);
    let flooded = mails(&pool, &address).await.len();
    let told = request_mail(&base, &guests[0].field("token")).await;
    svc.mail_reset_link(&address, &shop()).await.unwrap();
    let written = mails(&pool, &address).await;
    let (_, rest) = written.last().unwrap().body.split_once("#/reset?token=").unwrap();
    let reset = complete(&base, rest.lines().next().unwrap(), NEW).await.status;
    let asked = ask(&base, &address).await.status;
    svc.mail_reset_link(&address, &shop()).await.unwrap();
    let full = (mails(&pool, &address).await.len(), counted(&pool, &address).await);
    for guest in &guests {
        cleanup_user(&pool, &guest.field("user_id")).await;
    }
    clean(&pool, &owner, &address).await;

    assert!(all_ran);
    assert_eq!(flooded, QUOTA as usize - 1);
    assert_eq!((told.status, told.text.as_str()), (202, ""));
    assert_eq!((reset, asked), (204, 202), "the reset still reaches the owner");
    assert_eq!(full, (QUOTA as usize, Some(QUOTA)));
}

/// A deployment where no live subscription reads the mail command: every counted request reaches the error log and
/// the counter. The subscriptions change only inside a transaction that rolls back.
#[tokio::test]
async fn a_shop_without_a_mail_consumer_is_reported() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let topic = mailevents::SEND_REQUESTED.contract().topic;
    let mut seen = Vec::new();
    for consumed in [false, true] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE asyncevents.subscriptions SET state = 'retired' WHERE topic = $1")
            .bind(topic)
            .execute(&mut *tx)
            .await
            .unwrap();
        if consumed {
            sqlx::query(
                "INSERT INTO asyncevents.subscriptions \
                   (subscription_id, topic, contract_version, state, cursor_generation, cursor_xid, cursor_tie, \
                    spec_hash, start_kind, updated_at) \
                 VALUES ($1, $2, 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
            )
            .bind(format!("test-{}", suffix()))
            .bind(topic)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        let admitted = svc
            .store
            .admit_mail_tx(&mut tx, Purpose::EmailVerification, &email())
            .await;
        tx.rollback().await.unwrap();
        let (logs, subscriber) = captured_logs();
        let before = unread_mails().get();
        admitted.unwrap().unwrap().report_if_unread();
        let counted = unread_mails().get() > before;
        drop(subscriber);
        let lines = logs
            .lock()
            .unwrap()
            .matches("no module consumes mail.send_requested")
            .count();
        seen.push((lines, consumed || counted));
    }
    assert_eq!(seen, [(1, true), (0, true)]);
}

/// The runtime is this one thread, so the lines of the server and of its task are caught.
#[tokio::test]
async fn no_log_line_holds_a_verification_token_or_an_address() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let here = register(&pool, &base, &email).await;
    let (logs, subscriber) = captured_logs();
    let asked = request_mail(&base, &here.field("token")).await.status;
    until_counted(&pool, &email).await;
    let token = token_in(&mails(&pool, &email).await[0]);
    let done = (verify(&base, &token).await.status, verify(&base, &token).await.status);
    drop(subscriber);
    clean(&pool, &here.field("user_id"), &email).await;
    let logs = logs.lock().unwrap();
    assert_eq!((asked, done), (202, (204, 404)));
    assert!(
        logs.contains("accounts.one_time_tokens"),
        "the server's lines are caught"
    );
    assert!(!logs.contains(&token) && !logs.contains(&email));
}
