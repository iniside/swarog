//! The bounds on verification mail beside the one per address: per asking account and for the whole deployment, and
//! the language a registration asks for.

use accountsapi::CustomerProfile as _;
use serde_json::json;

use super::email_verification::{request_mail, set_contact, token_in, verify};
use super::password_reset::{
    clean, counted, forget, forget_quota, hold_user, mails, shop, tokens_of, until_counted, until_waiting,
};
use super::prune::deliver_prune;
use super::shop_session::{captured_logs, email, post, serve, serve_bounded, Answer};
use super::*;
use crate::account_mail::limited_verification_mails;
use crate::store::one_time::{Quota, ACCOUNT_QUOTA, ACCOUNT_WINDOW_MINUTES, QUOTA};

/// The bound of a deployment only the calling test mails from.
fn deployment(per_hour: i32) -> Quota {
    Quota {
        key: format!("test-{}", suffix()).into_bytes(),
        ..Quota::of_deployment(per_hour)
    }
}

fn same(quota: &Quota) -> Quota {
    Quota {
        key: quota.key.clone(),
        ..*quota
    }
}

async fn spent(pool: &PgPool, quota: &Quota) -> Option<i32> {
    sqlx::query_scalar("SELECT requests FROM accounts.address_quotas WHERE address_digest = $1")
        .bind(&quota.key)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn age(pool: &PgPool, quota: &Quota, minutes: i32) {
    sqlx::query(
        "UPDATE accounts.address_quotas SET window_started_at = now() - make_interval(mins => $2) \
          WHERE address_digest = $1",
    )
    .bind(&quota.key)
    .bind(minutes)
    .execute(pool)
    .await
    .unwrap();
}

/// A guest whose contact email is a new address: its answer, id and address.
async fn guest_with_address(svc: &Service, base: &str) -> (Answer, String, String) {
    let guest = post(base, "guest", None, json!({})).await;
    let (user, address) = (guest.field("user_id"), email());
    set_contact(svc, &user, &address).await;
    (guest, user, address)
}

async fn until(done: impl Fn() -> bool) {
    for _ in 0..4000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("it never happened");
}

/// One request of `user` in the deployment `quota` bounds, worked on to its end.
async fn send(svc: &Service, user: &str, quota: &Quota) {
    let request = svc.count_verification_request(user).await.unwrap().unwrap();
    svc.mail_verification_link(&request, &shop(), quota).await.unwrap();
}

/// One account cannot mail many addresses, and what it is told is the same whether others spent an address's
/// quota or not: its own requests alone count.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_asks_for_five_mails_a_day_whatever_the_addresses() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let mut seen = Vec::new();
    for asked_by_others in [false, true] {
        let guest = post(&base, "guest", None, json!({})).await;
        let user = guest.field("user_id");
        let (mut answers, mut written, mut addresses) = (Vec::new(), 0, Vec::new());
        for _ in 0..ACCOUNT_QUOTA + 1 {
            let address = email();
            if asked_by_others {
                for _ in 0..QUOTA {
                    svc.mail_reset_link(&address, &shop()).await.unwrap();
                }
            }
            set_contact(&svc, &user, &address).await;
            let answer = request_mail(&base, &guest.field("token")).await;
            if answer.status == 202 {
                until_counted(&pool, &address).await;
            }
            written += mails(&pool, &address).await.len();
            answers.push((answer.status, answer.text));
            addresses.push(address);
        }
        let own = Quota::of_account(&user);
        let count = spent(&pool, &own).await;
        age(&pool, &own, ACCOUNT_WINDOW_MINUTES - 1).await;
        let same_day = svc.count_verification_request(&user).await.unwrap().is_some();
        age(&pool, &own, ACCOUNT_WINDOW_MINUTES).await;
        let next_day = svc.count_verification_request(&user).await.unwrap().is_some();
        forget_quota(&pool, &own).await;
        cleanup_user(&pool, &user).await;
        for address in &addresses {
            forget(&pool, address).await;
        }
        assert_eq!((count, same_day, next_day), (Some(ACCOUNT_QUOTA), false, true));
        assert_eq!(written, if asked_by_others { 0 } else { ACCOUNT_QUOTA as usize });
        seen.push(answers);
    }
    assert_eq!(seen[0], seen[1]);
    let last = seen[0].pop().unwrap();
    assert!(seen[0].iter().all(|a| *a == (202, String::new())), "{:?}", seen[0]);
    assert_eq!(last.0, 429);
    assert!(last.1.contains("too many verification mails for this account today"));
}

/// Requests at once never pass the account's bound, and each one is told which side of it it fell on.
#[tokio::test(flavor = "multi_thread")]
async fn an_accounts_requests_at_once_stop_at_its_bound() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let (guest, user, address) = guest_with_address(&svc, &base).await;
    let token = guest.field("token");
    let asks = (0..ACCOUNT_QUOTA + 3).map(|_| request_mail(&base, &token));
    let answers = futures::future::join_all(asks).await;
    until_counted(&pool, &address).await;
    let count = spent(&pool, &Quota::of_account(&user)).await;
    clean(&pool, &user, &address).await;
    let of = |status| answers.iter().filter(|a| a.status == status).count();
    assert_eq!((of(202), of(429)), (ACCOUNT_QUOTA as usize, 3));
    assert_eq!(count, Some(ACCOUNT_QUOTA));
}

/// Many new accounts share the deployment's bound. Over it a registration stands, a request is answered as ever,
/// the mail leaves no token and no count of its address, and the operator is told. One thread, so the lines are
/// caught.
#[tokio::test]
async fn many_new_accounts_stop_at_the_deployments_bound() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let bound = deployment(2);
    let base = serve_bounded(&svc, same(&bound)).await;
    let (logs, subscriber) = captured_logs();
    let before = limited_verification_mails().get();
    let refusals = || logs.lock().unwrap().matches("hourly limit is used up").count();
    let mut accounts = Vec::new();
    for n in 0..3 {
        let address = email();
        let answer = post(&base, "register", None, json!({ "email": address, "password": PW })).await;
        if n < 2 {
            until_counted(&pool, &address).await;
        } else {
            until(|| refusals() == 1).await;
        }
        accounts.push((answer, address));
    }
    let asked = request_mail(&base, &accounts[2].0.field("token")).await;
    until(|| refusals() == 2).await;
    drop(subscriber);
    let told = limited_verification_mails().get() - before;
    let count = spent(&pool, &bound).await;
    let mut seen = Vec::new();
    for (answer, address) in &accounts {
        let user = answer.field("user_id");
        seen.push((
            answer.status,
            mails(&pool, address).await.len(),
            tokens_of(&pool, &user).await,
            counted(&pool, address).await,
            spent(&pool, &Quota::of_account(&user)).await,
        ));
    }
    let last = accounts[2].0.field("user_id");
    age(&pool, &bound, 60).await;
    send(&svc, &last, &bound).await;
    let next_hour = (mails(&pool, &accounts[2].1).await.len(), spent(&pool, &bound).await);
    for (answer, address) in &accounts {
        clean(&pool, &answer.field("user_id"), address).await;
    }
    forget_quota(&pool, &bound).await;

    assert_eq!((asked.status, asked.text.as_str()), (202, ""));
    assert_eq!(count, Some(2));
    assert_eq!(
        seen,
        [
            (200, 1, 1, Some(1), Some(1)),
            (200, 1, 1, Some(1), Some(1)),
            (200, 0, 0, None, Some(2))
        ]
    );
    assert!(told >= 2, "{told}");
    assert_eq!(next_hour, (1, Some(1)));
    let logs = logs.lock().unwrap();
    assert!(accounts.iter().all(|(_, address)| !logs.contains(address.as_str())));
}

/// Mails of different accounts at once never pass the deployment's bound.
#[tokio::test(flavor = "multi_thread")]
async fn mails_at_once_stop_at_the_deployments_bound() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let bound = deployment(2);
    let mut guests = Vec::new();
    for _ in 0..6 {
        let (_, user, address) = guest_with_address(&svc, &base).await;
        guests.push((user, address));
    }
    futures::future::join_all(guests.iter().map(|(user, _)| send(&svc, user, &bound))).await;
    let (mut written, mut tokens) = (0, 0);
    for (user, address) in &guests {
        written += mails(&pool, address).await.len();
        tokens += tokens_of(&pool, user).await;
        clean(&pool, user, address).await;
    }
    let count = spent(&pool, &bound).await;
    forget_quota(&pool, &bound).await;
    assert_eq!((written, tokens, count), (2, 2, Some(2)));
}

/// A mail that waits for its user row holds up no other account's.
#[tokio::test(flavor = "multi_thread")]
async fn a_mail_waiting_for_a_user_does_not_hold_the_deployments_count() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let bound = Arc::new(deployment(5));
    let (_, stuck, stuck_address) = guest_with_address(&svc, &base).await;
    let (_, free, free_address) = guest_with_address(&svc, &base).await;
    let (gate, pid) = hold_user(&svc, &stuck).await;
    let waiting = tokio::spawn({
        let (svc, stuck, bound) = (svc.clone(), stuck.clone(), bound.clone());
        async move { send(&svc, &stuck, &bound).await }
    });
    until_waiting(&pool, pid, 1).await;
    let passed = tokio::time::timeout(Duration::from_secs(20), send(&svc, &free, &bound)).await;
    let during = (mails(&pool, &free_address).await.len(), spent(&pool, &bound).await);
    gate.commit().await.unwrap();
    waiting.await.unwrap();
    let after = (mails(&pool, &stuck_address).await.len(), spent(&pool, &bound).await);
    clean(&pool, &stuck, &stuck_address).await;
    clean(&pool, &free, &free_address).await;
    forget_quota(&pool, &bound).await;
    assert!(passed.is_ok());
    assert_eq!((during, after), ((1, Some(1)), (1, Some(2))));
}

/// Nobody can block a reset with verifications: it is sent while both bounds are used up, and spends neither.
#[tokio::test(flavor = "multi_thread")]
async fn a_reset_is_sent_while_both_bounds_are_used_up() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let bound = deployment(1);
    let base = serve_bounded(&svc, same(&bound)).await;
    let address = email();
    let answer = post(&base, "register", None, json!({ "email": address, "password": PW })).await;
    until_counted(&pool, &address).await;
    let user = answer.field("user_id");
    let own = Quota::of_account(&user);
    while svc.count_verification_request(&user).await.unwrap().is_some() {}
    let refused = request_mail(&base, &answer.field("token")).await.status;
    svc.mail_reset_link(&address, &shop()).await.unwrap();
    let kinds: Vec<String> = mails(&pool, &address).await.into_iter().map(|m| m.kind).collect();
    let counts = (spent(&pool, &own).await, spent(&pool, &bound).await);
    clean(&pool, &user, &address).await;
    forget_quota(&pool, &bound).await;
    assert_eq!(refused, 429);
    assert_eq!(kinds, ["email-verification", "password-reset"]);
    assert_eq!(counts, (Some(ACCOUNT_QUOTA), Some(1)));
}

/// The prune keeps a count for as long as its window can run, and removes it after, waiting for no mail that is
/// being written.
#[tokio::test(flavor = "multi_thread")]
async fn the_session_prune_keeps_a_days_counts() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (live, held, old_deployment) = (deployment(9), deployment(9), deployment(9));
    let old = Quota::of_account(&format!("test-{}", suffix()));
    for quota in [&live, &held, &old_deployment, &old] {
        assert!(svc.store.count(&pool, quota).await.unwrap());
    }
    age(&pool, &live, ACCOUNT_WINDOW_MINUTES - 5).await;
    for quota in [&held, &old_deployment, &old] {
        age(&pool, quota, ACCOUNT_WINDOW_MINUTES).await;
    }
    let mut mailing = pool.begin().await.unwrap();
    assert!(svc.store.count(&mut *mailing, &held).await.unwrap());
    let handler = PruneHandler { svc: svc.clone() };
    let prune = deliver_prune(&pool, &handler, PRUNE_SCHEDULE_NAME);
    let done = tokio::time::timeout(Duration::from_secs(20), prune).await.is_ok();
    mailing.commit().await.unwrap();
    let mut left = Vec::new();
    for quota in [&live, &held, &old_deployment, &old] {
        left.push(spent(&pool, quota).await);
        forget_quota(&pool, quota).await;
    }
    assert!(done, "the prune waited for a mail");
    assert_eq!(left, [Some(1), Some(1), None, None]);
}

/// The language is saved with the account and is the mail's; anything but the two is refused before an account
/// exists.
#[tokio::test(flavor = "multi_thread")]
async fn a_registration_speaks_the_language_it_names() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve(&svc).await;
    let address = email();
    let mut refused = Vec::new();
    for bad in [
        json!(null),
        json!(""),
        json!("de"),
        json!("PL"),
        json!(" pl"),
        json!(1),
        json!(["pl"]),
    ] {
        let body = json!({ "email": address, "password": PW, "language": bad });
        refused.push(post(&base, "register", None, body).await.status);
    }
    let made = svc.store.password_identity(&address).await.unwrap().is_some();

    let mut seen = Vec::new();
    for language in [Some("pl"), Some("en"), None] {
        let address = email();
        let mut body = json!({ "email": address, "password": PW });
        if let Some(language) = language {
            body["language"] = language.into();
        }
        let answer = post(&base, "register", None, body).await;
        until_counted(&pool, &address).await;
        let user = answer.field("user_id");
        let mail = mails(&pool, &address).await.remove(0);
        let verified = verify(&base, &token_in(&mail)).await.status;
        let profile = svc.customer_profile(Identity::user(&user)).await.unwrap();
        clean(&pool, &user, &address).await;
        assert_eq!((answer.status, verified), (200, 204), "{language:?}");
        assert!(profile.contact_email == address && profile.contact_email_verified_at.is_some());
        seen.push((profile.language, mail.subject));
    }
    assert_eq!((refused, made), (vec![400; 7], false));
    let (pl, en) = ("Potwierdź adres e-mail", "Confirm your email address");
    let expected = [("pl", pl), ("en", en), ("", en)];
    assert_eq!(seen, expected.map(|(l, s)| (l.to_string(), s.to_string())));
}
