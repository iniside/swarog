//! Where a mail to a user may go: whose address is answered, when it counts as verified, who has none,
//! and that the read is on the internal edge only.

use accountsapi::{Contacts as _, CustomerDetails, CustomerProfile as _, UserContact};

use super::password_reset::suspend;
use super::*;
use crate::providers::ProviderConfig;
use crate::store::AgentInsert;

const METHOD: &str = "accounts.contactOf";

async fn ask(svc: &Service, uid: &str) -> UserContact {
    svc.contact_of(uid.into()).await.unwrap()
}

fn address(email: &str, verified: bool, language: &str, guest: bool) -> UserContact {
    UserContact::Address {
        email: email.into(),
        verified,
        language: language.into(),
        guest: Some(guest),
    }
}

async fn guest(svc: &Service) -> String {
    svc.create_guest(test_client()).await.unwrap().user_id
}

async fn save(svc: &Service, uid: &str, email: &str) {
    let details = CustomerDetails {
        contact_email: email.into(),
        language: "pl".into(),
        ..Default::default()
    };
    svc.update_customer_profile(Identity::user(uid), Some(details))
        .await
        .map(drop)
        .unwrap();
}

async fn verify(svc: &Service, uid: &str, email: &str) {
    let mut conn = svc.store.pool.acquire().await.unwrap();
    svc.store.verify_contact_email_tx(&mut conn, uid, email).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_address_is_answered_and_not_verified() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = guest(&svc).await;
    let mut seen = vec![ask(&svc, &uid).await];
    save(&svc, &uid, "a@x.io").await;
    seen.push(ask(&svc, &uid).await);
    verify(&svc, &uid, "a@x.io").await;
    seen.push(ask(&svc, &uid).await);
    save(&svc, &uid, "b@x.io").await;
    seen.push(ask(&svc, &uid).await);
    save(&svc, &uid, "").await;
    seen.push(ask(&svc, &uid).await);
    cleanup_user(&pool, &uid).await;

    let want = [
        UserContact::NoAddress,
        address("a@x.io", false, "pl", true),
        address("a@x.io", true, "pl", true),
        address("b@x.io", false, "pl", true),
        UserContact::NoAddress,
    ];
    assert!(seen == want, "{seen:?}");
}

/// The sign-in email is the contact email and makes its user no guest, whatever another address of the profile was proven to be.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_email_is_verified_only_by_its_own_proof() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("ct-{}@x.io", suffix().to_ascii_lowercase());
    let uid = svc
        .register(email.clone(), PW.into(), "Contact".into(), test_client())
        .await
        .unwrap()
        .user_id;
    let mut seen = vec![ask(&svc, &uid).await];
    verify(&svc, &uid, "old@x.io").await;
    seen.push(ask(&svc, &uid).await);
    verify(&svc, &uid, &email).await;
    seen.push(ask(&svc, &uid).await);
    // A guest who came to sign in with an email too is no guest any more.
    sqlx::query("INSERT INTO accounts.identities (provider, subject, user_id) VALUES ('guest', $1, $2::uuid)")
        .bind(format!("ct-{}", suffix()))
        .bind(&uid)
        .execute(&pool)
        .await
        .unwrap();
    seen.push(ask(&svc, &uid).await);
    cleanup_user(&pool, &uid).await;

    let want = [false, false, true, true].map(|verified| address(&email, verified, "", false));
    assert!(seen == want, "{seen:?}");
}

/// Each of them has a verified address in the profile, so only the account's state can leave it out.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_a_deleted_an_unknown_user_and_an_agent_have_no_address() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (suspended, deleted, parent) = (guest(&svc).await, guest(&svc).await, guest(&svc).await);
    let mut conn = pool.acquire().await.unwrap();
    let made = svc.store.insert_agent_user_tx(&mut conn, &parent, "Contact").await;
    drop(conn);
    let AgentInsert::Created(agent) = made.unwrap() else {
        panic!("no agent")
    };
    for uid in [&suspended, &deleted, &parent, &agent.id] {
        verify(&svc, uid, "a@x.io").await;
    }
    let before = [ask(&svc, &suspended).await, ask(&svc, &deleted).await];
    suspend(&pool, &suspended).await;
    let ticket = svc.begin_delete(Identity::user(&deleted)).await.unwrap().ticket;
    svc.delete_account(Identity::user(&deleted), ticket).await.unwrap();
    let mut after = Vec::new();
    for uid in [suspended.as_str(), &deleted, &agent.id, "not-an-id", ""] {
        after.push(ask(&svc, uid).await);
    }
    let of_parent = ask(&svc, &parent).await;
    cleanup_user(&pool, &agent.id).await;
    for uid in [&suspended, &deleted, &parent] {
        cleanup_user(&pool, uid).await;
    }

    let known = address("a@x.io", true, "", true);
    assert!(before == [known.clone(), known.clone()], "{before:?}");
    assert!(of_parent == known, "{of_parent:?}");
    assert!(after.iter().all(|c| *c == UserContact::NoAddress), "{after:?}");
}

/// What the module gives a gateway, in one process and through its manifest, has no way to the call,
/// while its internal edge serves it.
#[tokio::test(flavor = "multi_thread")]
async fn the_module_serves_the_call_on_the_internal_edge_and_offers_it_to_no_gateway() {
    let Some(pool) = test_pool().await else { return };
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool, transport.handle());
    let accounts = Accounts::new();
    accounts.register(&ctx).unwrap();
    let config = ProviderConfig::from_vars(&Default::default()).unwrap();
    let issuer = "http://127.0.0.1:8082/accounts/oidc";
    accounts
        .init_with(&ctx, config, false, Vec::new(), issuer, None)
        .unwrap();

    let mut server = edge::Server::new();
    for reg in ctx.contributions::<edge::EdgeReg>(edge::EDGE_SLOT) {
        reg.apply(&mut server);
    }
    assert!(server.methods().iter().any(|m| m == METHOD));

    let routed: Vec<opsapi::Operation> = ctx.contributions(opsapi::SLOT);
    let bound: Vec<opsapi::OpBinding> = ctx.contributions(opsapi::BINDING_SLOT);
    let local: Vec<opsapi::LocalOp> = ctx.contributions(opsapi::LOCAL_SLOT);
    let told: Vec<opsapi::DescribeManifest> = ctx.contributions(opsapi::DESCRIBE_SLOT);
    let offered: Vec<String> = routed
        .into_iter()
        .map(|o| o.method)
        .chain(bound.into_iter().map(|b| b.method))
        .chain(local.into_iter().map(|l| l.method))
        .chain(told.into_iter().flat_map(|m| m.ops).map(|o| o.method))
        .collect();
    assert!(offered.iter().any(|m| m == "accounts.customerProfile"));
    assert!(!offered.iter().any(|m| m == METHOD), "{offered:?}");
}
