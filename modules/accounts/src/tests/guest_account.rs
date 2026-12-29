//! A guest who registers: the same user with an email and a password, alone and beside everything else that
//! writes the user's logins.

use std::future::Future;

use accountsapi::{CustomerDetails, CustomerProfile as _, CustomerProfileView, Profile as _};
use opsapi::Status;
use serde_json::json;

use super::email_verification::{request_mail, set_contact, token_in, verify};
use super::guest::wired_with_guest;
use super::password_reset::{clean, forget, hold_user, mails, sign_in, suspend, until_counted, until_waiting};
use super::shop_session::{email, post, register, request, serve, Answer};
use super::*;
use crate::service_identities::RegisteredGuest;
use crate::store::one_time::Quota;
use crate::{LoginClient, PasswordReset};

async fn join(base: &str, bearer: &str, cookie: Option<&str>, body: serde_json::Value) -> Answer {
    let req = request(base, "guest/register", cookie, body).bearer_auth(bearer);
    Answer::read(req.send().await.unwrap()).await
}

fn form(email: &str) -> serde_json::Value {
    json!({ "email": email, "password": PW, "language": "pl" })
}

async fn registering(svc: Arc<Service>, user: String, email: String) -> Result<RegisteredGuest, Error> {
    svc.register_guest(&user, &email, PW.into(), "pl", LoginClient::op(TEST_CLIENT_ID))
        .await
}

fn status<T>(result: Result<T, Error>) -> Option<Status> {
    result.err().map(|e| e.status)
}

/// The user's identity providers, their `user.promoted` events and their sessions.
async fn logins(pool: &PgPool, user: &str) -> (Vec<String>, i64, Vec<String>) {
    let providers = sqlx::query_scalar("SELECT provider FROM accounts.identities WHERE user_id = $1::uuid ORDER BY 1")
        .bind(user)
        .fetch_all(pool)
        .await
        .unwrap();
    let sessions = sqlx::query_scalar("SELECT id::text FROM accounts.token_families WHERE user_id = $1::uuid")
        .bind(user)
        .fetch_all(pool)
        .await
        .unwrap();
    (providers, promoted_events(pool, user).await, sessions)
}

async fn profile(svc: &Service, user: &str) -> CustomerProfileView {
    svc.customer_profile(Identity::user(user)).await.unwrap()
}

/// Runs `first` and then `second` into the locked row of `user` and lets them go in that order.
async fn in_turn<A: Send + 'static, B: Send + 'static>(
    svc: &Service,
    user: &str,
    first: impl Future<Output = A> + Send + 'static,
    second: impl Future<Output = B> + Send + 'static,
) -> (A, B) {
    let (gate, holder) = hold_user(svc, user).await;
    let first = tokio::spawn(first);
    until_waiting(&svc.store.pool, holder, 1).await;
    let second = tokio::spawn(second);
    until_waiting(&svc.store.pool, holder, 2).await;
    gate.commit().await.unwrap();
    (first.await.unwrap(), second.await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_who_registers_stays_the_same_user_and_no_old_login_works() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired_with_guest(&pool).await;
    let base = serve(&svc).await;
    let email = email();
    let guest = svc.create_guest(test_client()).await.unwrap();
    let user = guest.user_id.clone();
    let device = svc.login_federated(GUEST.into(), guest.device_secret.clone(), test_client());
    let elsewhere = device.await.unwrap();
    let browser = svc.store.create_browser_session(&user).await.unwrap().unwrap();
    let pat = svc.create_pat(Identity::user(&user), "cli".into(), "read".into(), None, 30, false);
    let pat = pat.await.unwrap();
    let details = CustomerDetails {
        contact_email: "other@test.local".into(),
        first_name: "Ann".into(),
        last_name: "Kowalska".into(),
        phone: "600 700 800".into(),
        language: "en".into(),
    };
    let saved = svc.update_customer_profile(Identity::user(&user), Some(details));
    saved.await.unwrap();
    let handle = svc.me(Identity::user(&user)).await.unwrap().handle;

    let spelled = format!(" {} ", email.to_uppercase());
    let account = join(&base, &guest.token, Some(&guest.refresh_token), form(&spelled)).await;
    until_counted(&pool, &email).await;
    let written = mails(&pool, &email).await;
    let after = logins(&pool, &user).await;
    let to_provider: String = sqlx::query_scalar(
        "SELECT payload->>'to_provider' FROM asyncevents.events \
          WHERE topic = 'user.promoted' AND payload->>'user_id' = $1",
    )
    .bind(&user)
    .fetch_one(&pool)
    .await
    .unwrap();
    let registered = registered_events(&pool, &user).await;
    let me = svc.me(Identity::user(&user)).await.unwrap();
    let kept = profile(&svc, &user).await;
    let mut old_bearers = Vec::new();
    for token in [&guest.token, &elsewhere.token] {
        old_bearers.push(svc.tokens.verify_access(token).await.unwrap().is_some());
    }
    let mut old_cookies = Vec::new();
    for token in [&guest.refresh_token, &elsewhere.refresh_token] {
        old_cookies.push(post(&base, "refresh", Some(token), json!({})).await.status);
    }
    let device = svc.login_federated(GUEST.into(), guest.device_secret.clone(), test_client());
    let device = status(device.await);
    let browser_left = svc.store.browser_session(&browser.token).await.unwrap().is_some();
    let digest = <sha2::Sha256 as sha2::Digest>::digest(pat.token.as_bytes()).to_vec();
    let pat_left = svc.store.active_pat_by_hash(&digest).await.unwrap().is_some();
    let refreshed = post(&base, "refresh", Some(&account.refresh()), json!({})).await;
    let signed_in = sign_in(&base, &email, PW).await;
    let confirmed = verify(&base, &token_in(&written[0])).await.status;
    let verified = profile(&svc, &user).await.contact_email_verified_at.is_some();
    clean(&pool, &user, &email).await;

    assert_eq!(account.status, 200, "{}", account.text);
    assert_eq!(account.field("user_id"), user);
    assert!(account
        .cookie
        .contains("HttpOnly; SameSite=Strict; Path=/accounts/session"));
    assert_eq!(after, (vec!["password".to_string()], 1, vec![account.sid()]));
    assert_eq!((to_provider.as_str(), registered), ("password", 1));
    assert_eq!(me.handle, handle);
    assert_eq!(
        (kept.first_name, kept.last_name, kept.phone),
        ("Ann".into(), "Kowalska".into(), "600 700 800".into())
    );
    assert_eq!((kept.contact_email, kept.language), (email, "pl".into()));
    assert!(kept.contact_email_read_only && kept.contact_email_verified_at.is_none());
    assert_eq!((old_bearers, old_cookies), (vec![false, false], vec![401, 401]));
    assert_eq!(device, Some(Status::Unauthorized));
    assert!(!browser_left && !pat_left);
    assert_eq!((refreshed.status, signed_in), (200, 200));
    assert_eq!(
        (written.len(), written[0].subject.as_str()),
        (1, "Potwierdź adres e-mail")
    );
    assert_eq!((confirmed, verified), (204, true));
}

/// Each refusal with the words the page tells it by; the guest, their session, device secret and token stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_says_why_and_leaves_the_guest_whole() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired_with_guest(&pool).await;
    let base = serve(&svc).await;
    let closed = Arc::new(Service {
        tokens: test_tokens(&pool),
        store: Store { pool: pool.clone() },
        bus: Arc::new(Bus::new()),
        open_registration: false,
        providers: OnceLock::new(),
        authz: OnceLock::new(),
        argon_permits: Arc::new(Semaphore::new(2)),
        login_slots: Arc::new(Semaphore::new(32)),
        verifier: Arc::new(ArgonVerifier),
    });
    let closed = serve(&closed).await;
    let (taken, free) = (email(), email());
    let owner = register(&pool, &base, &taken).await;
    let guest = svc.create_guest(test_client()).await.unwrap();
    let user = guest.user_id.clone();
    let pat = svc.create_pat(Identity::user(&user), "cli".into(), "read".into(), None, 30, false);
    pat.await.unwrap();
    set_contact(&svc, &user, "other@test.local").await;
    let before = logins(&pool, &user).await;

    let (bearer, cookie) = (guest.token.as_str(), Some(guest.refresh_token.as_str()));
    let owners = owner.field("token");
    let with = |field: &str, value: serde_json::Value| {
        let mut body = form(&free);
        body[field] = value;
        body
    };
    let mut answers = Vec::new();
    for (base, bearer, body, code, words) in [
        (&base, "not-a-token", form(&free), 401, "not signed in"),
        (&base, owners.as_str(), form(&free), 409, "not a guest any more"),
        (&base, bearer, form(&taken), 409, "email already registered"),
        (
            &base,
            bearer,
            with("password", json!("password")),
            400,
            "password must have",
        ),
        (&base, bearer, with("password", json!(null)), 400, "malformed body"),
        (
            &base,
            bearer,
            with("email", json!("nobody")),
            400,
            "not an email address",
        ),
        (&base, bearer, with("language", json!("de")), 400, "unknown language"),
        (&closed, bearer, form(&free), 404, "registration is not enabled"),
    ] {
        answers.push((code, words, join(base, bearer, cookie, body).await));
    }
    suspend(&pool, &user).await;
    let suspended = join(&base, bearer, cookie, form(&free)).await;
    answers.push((401, accountsapi::ACCOUNT_SUSPENDED, suspended));
    sqlx::query("DELETE FROM accounts.suspensions WHERE user_id = $1::uuid")
        .bind(&user)
        .execute(&pool)
        .await
        .unwrap();

    let after = logins(&pool, &user).await;
    let contact = profile(&svc, &user).await.contact_email;
    let pats = svc.list_pats(Identity::user(&user)).await.unwrap().len();
    let device = svc.login_federated(GUEST.into(), guest.device_secret.clone(), test_client());
    let device = device.await.map(|s| s.user_id).ok();
    let refreshed = post(&base, "refresh", cookie, json!({})).await.status;
    let owner_signs_in = sign_in(&base, &taken, PW).await;
    let written = mails(&pool, &free).await.len();
    clean(&pool, &user, &free).await;
    clean(&pool, &owner.field("user_id"), &taken).await;

    for (code, words, answer) in answers {
        assert_eq!(answer.status, code, "{words}: {}", answer.text);
        assert!(answer.field("err").starts_with(words), "{words}: {}", answer.text);
        assert!(answer.cookie.is_empty(), "{words}");
    }
    assert_eq!(after, before);
    assert_eq!(before.0, ["guest"]);
    assert_eq!((contact.as_str(), pats, written), ("other@test.local", 1, 0));
    assert_eq!(device, Some(user));
    assert_eq!((refreshed, owner_signs_in), (200, 200));
}

/// A guest who confirmed the address already is asked for nothing; with another address they start over.
#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_address_stays_confirmed_only_when_it_is_the_one_registered() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let mut seen = Vec::new();
    for same in [true, false] {
        let (proved, other) = (email(), email());
        let guest = post(&base, "guest", None, json!({})).await;
        let user = guest.field("user_id");
        set_contact(&svc, &user, &proved).await;
        assert_eq!(request_mail(&base, &guest.field("token")).await.status, 202);
        until_counted(&pool, &proved).await;
        let token = token_in(&mails(&pool, &proved).await[0]);
        assert_eq!(verify(&base, &token).await.status, 204);

        let chosen = if same { &proved } else { &other };
        let account = join(&base, &guest.field("token"), None, form(chosen)).await;
        if same {
            tokio::time::sleep(Duration::from_millis(300)).await;
        } else {
            until_counted(&pool, chosen).await;
        }
        let asked: i32 = sqlx::query_scalar("SELECT requests FROM accounts.address_quotas WHERE address_digest = $1")
            .bind(Quota::of_account(&user).key)
            .fetch_one(&pool)
            .await
            .unwrap();
        let verified = profile(&svc, &user).await.contact_email_verified_at.is_some();
        seen.push((account.status, verified, asked, mails(&pool, chosen).await.len()));
        clean(&pool, &user, &proved).await;
        forget(&pool, &other).await;
    }
    assert_eq!(seen, [(200, true, 1, 1), (200, false, 2, 1)]);
}

/// The second of two calls was let in by the same bearer and finds an account.
#[tokio::test(flavor = "multi_thread")]
async fn two_registrations_of_one_guest_make_one_account() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (email, second_email) = (email(), email());
    let guest = post(&base, "guest", None, json!({})).await;
    let user = guest.field("user_id");
    let call = |email: &str| {
        let (base, token, body) = (base.clone(), guest.field("token"), form(email));
        async move { join(&base, &token, None, body).await }
    };
    let (first, second) = in_turn(&svc, &user, call(&email), call(&second_email)).await;
    until_counted(&pool, &email).await;
    let after = logins(&pool, &user).await;
    let other = svc.store.password_identity(&second_email).await.unwrap().is_some();
    clean(&pool, &user, &email).await;

    assert_eq!((first.status, second.status), (200, 409), "{}", second.text);
    assert_eq!(second.field("err"), "not a guest any more");
    assert_eq!(after, (vec!["password".to_string()], 1, vec![first.sid()]));
    assert!(!other);
}

/// Two guests who take one email at once: one has it, the other stays a guest.
#[tokio::test(flavor = "multi_thread")]
async fn one_email_goes_to_one_of_two_guests() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = email();
    let one = svc.create_guest(test_client()).await.unwrap().user_id;
    let two = svc.create_guest(test_client()).await.unwrap().user_id;
    let (a, b) = tokio::join!(
        registering(svc.clone(), one.clone(), email.clone()),
        registering(svc.clone(), two.clone(), email.clone()),
    );
    let mut answers = [(status(a), &one), (status(b), &two)];
    answers.sort_by_key(|(status, _)| status.is_some());
    let winner = logins(&pool, answers[0].1).await;
    let loser = logins(&pool, answers[1].1).await;
    cleanup_user(&pool, &one).await;
    cleanup_user(&pool, &two).await;

    assert_eq!([answers[0].0, answers[1].0], [None, Some(Status::Conflict)]);
    assert_eq!((winner.0, winner.1), (vec!["password".to_string()], 1));
    assert_eq!((loser.0, loser.1, loser.2.len()), (vec!["guest".to_string()], 0, 1));
}

/// Either order tells the promotion once. A link that comes second is refused: its token is from before.
#[tokio::test(flavor = "multi_thread")]
async fn a_registration_and_a_link_promote_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let mut seen = Vec::new();
    for link_first in [true, false] {
        let user = svc.create_guest(test_client()).await.unwrap().user_id;
        let register = registering(svc.clone(), user.clone(), email());
        let link = {
            let (svc, user, subject) = (svc.clone(), user.clone(), format!("epic-{}", suffix()));
            async move { svc.link_identity(&user, "epic", &subject).await }
        };
        let (registered, linked) = if link_first {
            let (linked, registered) = in_turn(&svc, &user, link, register).await;
            (registered, linked)
        } else {
            in_turn(&svc, &user, register, link).await
        };
        let (providers, promoted, _) = logins(&pool, &user).await;
        cleanup_user(&pool, &user).await;
        seen.push((status(registered), status(linked), providers.join(" "), promoted));
    }
    assert_eq!(
        seen,
        [
            (Some(Status::Conflict), None, "epic guest".to_string(), 1),
            (None, Some(Status::Unavailable), "password".to_string(), 1),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registration_beside_a_deletion_leaves_no_login() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let mut seen = Vec::new();
    for deleted_first in [true, false] {
        let email = email();
        let user = svc.create_guest(test_client()).await.unwrap().user_id;
        let ticket = svc.begin_delete(Identity::user(&user)).await.unwrap().ticket;
        let register = registering(svc.clone(), user.clone(), email.clone());
        let delete = {
            let (svc, user) = (svc.clone(), user.clone());
            async move { svc.delete_account(Identity::user(&user), ticket).await }
        };
        let (registered, deleted) = if deleted_first {
            let (deleted, registered) = in_turn(&svc, &user, delete, register).await;
            (registered, deleted)
        } else {
            in_turn(&svc, &user, register, delete).await
        };
        let promoted = promoted_events(&pool, &user).await;
        let left = svc.store.password_identity(&email).await.unwrap().is_some();
        cleanup_user(&pool, &user).await;
        seen.push((status(registered), status(deleted), promoted, left));
    }
    assert_eq!(
        seen,
        [(Some(Status::Unauthorized), None, 0, false), (None, None, 1, false)]
    );
}

/// A guest has no password to change or reset. A reset that waited for the registration ends its session.
#[tokio::test(flavor = "multi_thread")]
async fn a_registration_beside_a_password_change_and_a_reset() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let mut seen = Vec::new();
    for reset_first in [true, false] {
        let email = email();
        let user = svc.create_guest(test_client()).await.unwrap().user_id;
        let register = registering(svc.clone(), user.clone(), email.clone());
        let reset = {
            let (svc, user) = (svc.clone(), user.clone());
            async move { svc.reset_password(&user).await }
        };
        let (registered, reset) = if reset_first {
            let (reset, registered) = in_turn(&svc, &user, reset, register).await;
            (registered, reset)
        } else {
            in_turn(&svc, &user, register, reset).await
        };
        let issued = match reset.unwrap() {
            PasswordReset::Reset { password, .. } => Some(password),
            _ => None,
        };
        let sessions = logins(&pool, &user).await.2.len();
        let own = sign_in(&base, &email, PW).await;
        let issued = match issued {
            Some(password) => Some(sign_in(&base, &email, &password).await),
            None => None,
        };
        cleanup_user(&pool, &user).await;
        seen.push((status(registered), sessions, own, issued));
    }

    let email = email();
    let user = svc.create_guest(test_client()).await.unwrap().user_id;
    let (gate, holder) = hold_user(&svc, &user).await;
    let registered = tokio::spawn(registering(svc.clone(), user.clone(), email));
    until_waiting(&pool, holder, 1).await;
    let client = LoginClient::op(TEST_CLIENT_ID);
    let change = svc.change_password(&user, PW.into(), "Another-1-pass".into(), client);
    let changed = status(change.await);
    gate.commit().await.unwrap();
    let registered = status(registered.await.unwrap());
    cleanup_user(&pool, &user).await;

    assert_eq!(seen, [(None, 1, 200, None), (None, 0, 401, Some(200))]);
    assert_eq!((changed, registered), (Some(Status::Conflict), None));
}

/// A device secret verified just before the registration signs nobody in after it, and never makes a user.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_sign_in_beside_a_registration_leaves_no_session() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired_with_guest(&pool).await;
    let mut seen = Vec::new();
    for sign_in_first in [true, false] {
        let guest = svc.create_guest(test_client()).await.unwrap();
        let user = guest.user_id.clone();
        let register = registering(svc.clone(), user.clone(), email());
        let device = {
            let (svc, secret) = (svc.clone(), guest.device_secret.clone());
            async move { svc.login_federated(GUEST.into(), secret, test_client()).await }
        };
        let (registered, device) = if sign_in_first {
            let (device, registered) = in_turn(&svc, &user, device, register).await;
            (registered, device)
        } else {
            in_turn(&svc, &user, register, device).await
        };
        let (providers, _, sessions) = logins(&pool, &user).await;

        // Verified before the registration, at the identity's lock only after it.
        let (subject, _) = guest.device_secret.split_once('.').unwrap();
        let client = LoginClient::op(TEST_CLIENT_ID);
        let late = svc.external_login(GUEST, subject, "guest:late", None, client, "federated");
        let late = status(late.await);
        let made: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts.identities WHERE subject = $1)")
            .bind(subject)
            .fetch_one(&pool)
            .await
            .unwrap();
        cleanup_user(&pool, &user).await;
        assert_eq!((providers, sessions.len()), (vec!["password".to_string()], 1));
        assert_eq!((late, made), (Some(Status::Unauthorized), false));
        seen.push((status(registered), status(device)));
    }
    assert_eq!(seen, [(None, None), (None, Some(Status::Unauthorized))]);
}
