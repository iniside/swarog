//! The customer's own profile: whose email it shows, what it accepts, who reads it and when it goes.

use accountsapi::{CustomerDetails, CustomerProfile as _, CustomerProfileView, MAX_PERSON_NAME_BYTES};
use opsapi::Status;

use super::*;

fn details(contact_email: &str) -> CustomerDetails {
    CustomerDetails {
        contact_email: contact_email.into(),
        first_name: "Zofia".into(),
        last_name: "Żak".into(),
        phone: "+48 123-456-789".into(),
        language: "pl".into(),
    }
}

async fn register(svc: &Service, email: &str) -> String {
    svc.register(email.into(), PW.into(), "Customer".into(), test_client())
        .await
        .unwrap()
        .user_id
}

async fn guest(svc: &Service) -> String {
    svc.create_guest(test_client()).await.unwrap().user_id
}

async fn read(svc: &Service, uid: &str) -> CustomerProfileView {
    svc.customer_profile(Identity::user(uid)).await.unwrap()
}

async fn save(svc: &Service, uid: &str, details: CustomerDetails) -> Result<CustomerProfileView, opsapi::Error> {
    svc.update_customer_profile(Identity::user(uid), Some(details)).await
}

async fn mark_verified(pool: &PgPool, uid: &str) {
    sqlx::query("UPDATE accounts.customer_profiles SET email_verified_at = now() WHERE user_id = $1::uuid")
        .bind(uid)
        .execute(pool)
        .await
        .unwrap();
}

async fn rows(pool: &PgPool, uid: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts.customer_profiles WHERE user_id = $1::uuid")
        .bind(uid)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A user with no row, which is every account made before the table, reads as empty but for the
/// sign-in email, and reading writes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_without_a_row_reads_as_empty_with_its_sign_in_email() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("cp-{}@x.io", suffix().to_ascii_lowercase());
    let uid = register(&svc, &email).await;

    let seen = read(&svc, &uid).await;
    let written = rows(&pool, &uid).await;
    cleanup_user(&pool, &uid).await;

    assert!(
        seen == CustomerProfileView {
            contact_email: email,
            contact_email_read_only: true,
            ..Default::default()
        }
    );
    assert_eq!(written, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_email_is_read_only_and_keeps_its_verification() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("cp-{}@x.io", suffix().to_ascii_lowercase());
    let uid = register(&svc, &email).await;

    let other = save(&svc, &uid, details("other@x.io")).await.map(drop).unwrap_err();
    let refused_rows = rows(&pool, &uid).await;
    let without = save(&svc, &uid, details("")).await.unwrap();
    mark_verified(&pool, &uid).await;
    let with = save(&svc, &uid, details(&format!(" {} ", email.to_ascii_uppercase())))
        .await
        .unwrap();
    let seen = read(&svc, &uid).await;
    // A verification of an address that is not the sign-in email says nothing about it.
    sqlx::query("UPDATE accounts.customer_profiles SET contact_email = 'old@x.io' WHERE user_id = $1::uuid")
        .bind(&uid)
        .execute(&pool)
        .await
        .unwrap();
    let stale = read(&svc, &uid).await;
    cleanup_user(&pool, &uid).await;

    assert_eq!((other.status, refused_rows), (Status::Invalid, 0));
    assert!(!other.msg.contains("other@x.io"), "a refusal never repeats the value");
    assert!(without.contact_email == email && without.contact_email_read_only);
    assert!(without.contact_email_verified_at.is_none());
    assert!(with.contact_email == email && with.contact_email_verified_at.is_some());
    assert!(seen == with, "the update answers what a read then answers");
    assert!(stale.contact_email == email && stale.contact_email_verified_at.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_sets_changes_and_clears_an_unproven_email() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = guest(&svc).await;

    let empty = read(&svc, &uid).await;
    let first = save(&svc, &uid, details(" Guest@X.io ")).await.unwrap();
    mark_verified(&pool, &uid).await;
    let same = save(&svc, &uid, details("guest@x.io")).await.unwrap();
    let changed = save(&svc, &uid, details("next@x.io")).await.unwrap();
    let seen = read(&svc, &uid).await;
    let cleared = save(&svc, &uid, CustomerDetails::default()).await.unwrap();
    cleanup_user(&pool, &uid).await;

    assert!(empty == CustomerProfileView::default());
    assert!(first.contact_email == "guest@x.io" && !first.contact_email_read_only);
    assert!(first.contact_email_verified_at.is_none());
    assert!(
        same.contact_email_verified_at.is_some(),
        "the same address stays verified"
    );
    assert!(changed.contact_email == "next@x.io" && changed.contact_email_verified_at.is_none());
    assert!(seen == changed);
    assert_eq!(
        [&seen.first_name, &seen.last_name, &seen.phone, &seen.language],
        ["Zofia", "Żak", "+48 123-456-789", "pl"]
    );
    assert!(cleared == CustomerProfileView::default());
}

/// Any operator-made account and one with two password identities: the oldest email wins, and a
/// subject that is no email is none.
#[tokio::test(flavor = "multi_thread")]
async fn the_oldest_password_subject_that_is_an_email_is_the_contact_email() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let tag = suffix().to_ascii_lowercase();
    let made = async |subject: String| {
        let Ok((user, _)) = svc.create_password_account(&subject, "Made").await.unwrap() else {
            panic!("not created")
        };
        user.id
    };
    let operator_made = made(format!("op-{tag}@x.io")).await;
    let two = made(format!("z-{tag}@x.io")).await;
    let named = made(format!("login-{tag}")).await;
    for (uid, subject, age) in [(&two, format!("a-{tag}@x.io"), -60), (&two, format!("older-{tag}"), 60)] {
        sqlx::query(
            "INSERT INTO accounts.identities (provider, subject, user_id, created_at) \
             VALUES ('password', $1, $2::uuid, now() - make_interval(secs => $3))",
        )
        .bind(subject)
        .bind(uid)
        .bind(f64::from(age))
        .execute(&pool)
        .await
        .unwrap();
    }

    let first = read(&svc, &operator_made).await;
    let second = read(&svc, &two).await;
    let nameless = read(&svc, &named).await;
    let set = save(&svc, &named, details("named@x.io")).await.unwrap();
    for uid in [&operator_made, &two, &named] {
        cleanup_user(&pool, uid).await;
    }

    assert!(first.contact_email == format!("op-{tag}@x.io") && first.contact_email_read_only);
    assert_eq!(second.contact_email, format!("z-{tag}@x.io"));
    assert!(
        nameless == CustomerProfileView::default(),
        "a user name is no contact email"
    );
    assert_eq!(set.contact_email, "named@x.io");
}

/// Addresses kept under a wider rule: one the account signs in with, and one a guest saved. Neither is refused
/// until it is changed, and the new one is held to the rule.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_address_no_mail_can_go_to_stays_until_it_is_changed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let old = format!("€{}@x.io", suffix().to_ascii_lowercase());
    let member = register(&svc, &old).await;
    let visitor = guest(&svc).await;
    for uid in [&member, &visitor] {
        sqlx::query("INSERT INTO accounts.customer_profiles (user_id, contact_email) VALUES ($1::uuid, $2)")
            .bind(uid)
            .bind(&old)
            .execute(&pool)
            .await
            .unwrap();
    }

    let mut seen = Vec::new();
    for uid in [&member, &visitor] {
        let before = read(&svc, uid).await;
        let mailed = svc.check_verifiable(uid).await.map_err(|e| e.msg);
        let kept = save(&svc, uid, details(&old)).await;
        let other = save(&svc, uid, details("€@x.io")).await.map_err(|e| e.msg);
        let changed = save(&svc, uid, details("new@x.io")).await;
        let back = save(&svc, uid, details(&old)).await.map_err(|e| e.status);
        seen.push((before, mailed, kept, other, changed, back));
    }
    let signed_in = svc.login(old.clone(), PW.into(), test_client()).await;
    for uid in [&member, &visitor] {
        cleanup_user(&pool, uid).await;
    }

    assert!(signed_in.is_ok(), "the old address still signs in");
    for (before, mailed, kept, other, changed, back) in seen {
        assert!(before.contact_email == old && !before.contact_email_read_only);
        assert_eq!(mailed.unwrap_err(), "no mail can be sent to the contact email");
        let kept = kept.unwrap();
        assert!(kept.contact_email == old && kept.first_name == "Zofia");
        assert_eq!(other.err().as_deref(), Some("contact email is not an email address"));
        assert_eq!(changed.unwrap().contact_email, "new@x.io");
        assert_eq!(back.err(), Some(Status::Invalid), "it is new input again");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_field_is_refused_and_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = guest(&svc).await;
    let long = "é".repeat(MAX_PERSON_NAME_BYTES / 2);

    let cases: [fn(&mut CustomerDetails); 14] = [
        |d| d.contact_email = "not an email".into(),
        |d| d.contact_email = "a@１.２.３.４".into(),
        |d| d.contact_email = "a@x.io\r\nBcc: b@x.io".into(),
        |d| d.first_name = "Zo\0fia".into(),
        |d| d.last_name = "Ż\nak".into(),
        |d| d.first_name = "Zo\u{200b}fia".into(),
        |d| d.last_name = "\u{202e}kaŻ".into(),
        |d| d.contact_email = "a\u{feff}@x.io".into(),
        |d| d.first_name = format!("a{}", "é".repeat(MAX_PERSON_NAME_BYTES / 2)),
        |d| d.phone = "123\t456".into(),
        |d| d.phone = "call me".into(),
        |d| d.phone = "+-".into(),
        |d| d.phone = "1".repeat(accountsapi::MAX_PHONE_BYTES + 1),
        |d| d.language = "xx".into(),
    ];
    let mut outcomes = Vec::new();
    for break_it in cases {
        let mut broken = details("a@x.io");
        break_it(&mut broken);
        outcomes.push(save(&svc, &uid, broken).await.map(drop).map_err(|e| e.status));
    }
    let written = rows(&pool, &uid).await;
    let at_cap = save(
        &svc,
        &uid,
        CustomerDetails {
            first_name: format!("  {long} "),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    cleanup_user(&pool, &uid).await;

    assert_eq!(outcomes, vec![Err(Status::Invalid); 14]);
    assert_eq!(written, 0);
    assert_eq!(at_cap.first_name, long);
}

/// The user is the bearer's: another user's profile stays as it was, and no user, an agent and a
/// suspended user save none.
#[tokio::test(flavor = "multi_thread")]
async fn each_caller_reaches_only_their_own_profile() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (a, b) = (guest(&svc).await, guest(&svc).await);
    let parent = register(&svc, &format!("cp-{}@x.io", suffix())).await;
    let agent = accountsapi::AgentAccounts::create_agent(&*svc, Identity::user(&parent), "Bot".into())
        .await
        .unwrap()
        .id;

    let saved = save(&svc, &a, details("a@x.io")).await.unwrap();
    let others = read(&svc, &b).await;
    save(&svc, &b, details("b@x.io")).await.unwrap();
    let mine = read(&svc, &a).await;

    let status = |r: Result<CustomerProfileView, opsapi::Error>| r.map(drop).map_err(|e| e.status);
    let agent_read = status(svc.customer_profile(Identity::user(&agent)).await);
    let agent_save = status(save(&svc, &agent, details("")).await);
    let nobody = status(svc.customer_profile(Identity::none()).await);
    let gone = status(save(&svc, "00000000-0000-4000-8000-000000000000", details("")).await);
    sqlx::query("INSERT INTO accounts.suspensions (user_id, suspended_by) VALUES ($1::uuid, 'operator:test')")
        .bind(&b)
        .execute(&pool)
        .await
        .unwrap();
    let suspended = save(&svc, &b, details("c@x.io")).await.map(drop).map_err(|e| e.msg);
    let public = accountsapi::Directory::users_by_id(&*svc, vec![a.clone()])
        .await
        .unwrap();
    for uid in [&agent, &parent, &a, &b] {
        cleanup_user(&pool, uid).await;
    }

    assert!(others == CustomerProfileView::default());
    assert!(mine == saved);
    assert_eq!(
        (agent_read, agent_save),
        (Err(Status::Forbidden), Err(Status::Forbidden))
    );
    assert_eq!((nobody, gone), (Err(Status::Invalid), Err(Status::NotFound)));
    assert_eq!(suspended, Err(accountsapi::ACCOUNT_SUSPENDED.to_string()));
    let public = serde_json::to_string(&public).unwrap();
    for private in ["a@x.io", "Zofia", "Żak", "123-456-789"] {
        assert!(!public.contains(private), "the directory holds {private}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_the_account_removes_the_profile() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = guest(&svc).await;
    save(&svc, &uid, details("a@x.io")).await.unwrap();
    let before = rows(&pool, &uid).await;

    let ticket = svc.begin_delete(Identity::user(&uid)).await.unwrap().ticket;
    svc.delete_account(Identity::user(&uid), ticket).await.unwrap();
    let after = rows(&pool, &uid).await;
    let late = save(&svc, &uid, details("a@x.io"))
        .await
        .map(drop)
        .map_err(|e| e.status);
    cleanup_user(&pool, &uid).await;

    assert_eq!((before, after), (1, 0));
    assert_eq!(late, Err(Status::NotFound));
}

/// A request without the `details` wrapper is refused, never read as an empty profile.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_without_details_keeps_the_profile() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = guest(&svc).await;
    let saved = save(&svc, &uid, details("a@x.io")).await.unwrap();
    let bare = svc.update_customer_profile(Identity::user(&uid), None).await;
    let after = read(&svc, &uid).await;
    cleanup_user(&pool, &uid).await;
    assert_eq!(bare.map(drop).map_err(|e| e.status), Err(Status::Invalid));
    assert!(after == saved);
}

/// A suspension that commits while a save waits for the user row refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspension_beside_a_save_refuses_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = guest(&svc).await;
    let mut gate = pool.begin().await.unwrap();
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    assert!(svc.store.lock_user_row_tx(&mut gate, &uid).await.unwrap());
    sqlx::query("INSERT INTO accounts.suspensions (user_id, suspended_by) VALUES ($1::uuid, 'operator:test')")
        .bind(&uid)
        .execute(&mut *gate)
        .await
        .unwrap();
    let saving = tokio::spawn({
        let (svc, uid) = (svc.clone(), uid.clone());
        async move { save(&svc, &uid, details("a@x.io")).await.map(drop).map_err(|e| e.msg) }
    });
    let waited = blocked_query(&pool, holder).await.is_some();
    gate.commit().await.unwrap();
    let saved = saving.await.unwrap();
    let written = rows(&pool, &uid).await;
    cleanup_user(&pool, &uid).await;
    assert!(waited);
    assert_eq!((saved, written), (Err(accountsapi::ACCOUNT_SUSPENDED.to_string()), 0));
}

#[test]
fn the_contact_email_cap_refuses_one_byte_over_and_not_at_it() {
    use crate::conformance::conformance_customer_contact_email_rejected as over_cap;
    let cap = accountsapi::MAX_EMAIL_BYTES;
    assert!(!over_cap(cap) && over_cap(cap + 1));
}
