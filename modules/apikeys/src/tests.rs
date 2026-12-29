//! Unit tests for the dev-seed contract (pure, over the consts) + the `apikeys.keys`
//! capability (the `Keys` trait the gateway resolves) over the live store — now hashed +
//! role-JOINed. The pure role/key store CRUD lives in `store_tests.rs`.

use super::*;
use crate::store::Store;
use crate::store_tests::{cleanup, db_test_lock, test_pool, unique_name};
use apikeysapi::Keys as _;

// ---- Unit: the dev-seed contract (no DB) -----------------------------------

/// The `dev-client` ROLE carries the user-facing methods but NOT `match.report` (the
/// trusted-server op — the harness's real negative case); `dev-server` is `full`. The dev
/// KEYS map to those roles with the well-known plaintext secrets.
#[test]
fn dev_seed_role_and_key_contract() {
    let client_policy = DEV_SEED_ROLES
        .iter()
        .find(|(name, _)| *name == "dev-client")
        .expect("dev-client role seeded")
        .1;
    assert!(client_policy.split(',').any(|m| m == "accounts.login"));
    assert!(client_policy.split(',').any(|m| m == "leaderboard.topScores"));
    assert!(
        !client_policy.split(',').any(|m| m == "match.report"),
        "dev-client must NOT carry match.report (trusted-server op)"
    );

    // Wallet's split: the two READS are user-facing, the two MOVEMENTS are not. A
    // user-facing key that could reach `wallet.credit`/`wallet.debit` would let a client
    // move its own money — the one thing the contract's "no user-facing mutation" rules
    // out. Asserted as whole entries, in BOTH directions: a positive-only check stays green
    // if someone pastes the full method list in.
    assert!(client_policy.split(',').any(|m| m == "wallet.myBalances"));
    assert!(client_policy.split(',').any(|m| m == "wallet.listCurrencies"));
    for movement in ["wallet.credit", "wallet.debit"] {
        assert!(
            !client_policy.split(',').any(|m| m == movement),
            "dev-client must NOT carry {movement} — money is never movable from a user key"
        );
    }

    let server_policy = DEV_SEED_ROLES
        .iter()
        .find(|(name, _)| *name == "dev-server")
        .expect("dev-server role seeded")
        .1;
    assert_eq!(server_policy, "full");

    // The keys reference those roles with the well-known plaintext secrets.
    assert_eq!(
        DEV_SEED_KEYS,
        &[
            ("dev-client", "dev-key-client", "dev-client"),
            ("dev-server", "dev-key-server", "dev-server"),
            ("dev-storefront", "dev-key-storefront", "dev-storefront"),
        ]
    );
}

/// The storefront key is public, so its role holds the public catalogue reads and the operations a
/// customer runs on their own account and orders, each of which needs a user, and nothing else.
#[test]
fn the_storefront_role_holds_exactly_the_catalogue_reads_and_the_customers_own_ops() {
    let policy = DEV_SEED_ROLES
        .iter()
        .find(|(name, _)| *name == "dev-storefront")
        .expect("dev-storefront role seeded")
        .1;
    let pinned = [
        ("store.listProducts", "none"),
        ("store.getProduct", "none"),
        ("store.listFamilies", "none"),
        ("store.getFamily", "none"),
        ("store.familyCards", "none"),
        ("store.listDeliveryMethods", "none"),
        ("store.checkProducts", "none"),
        ("store.quoteCart", "none"),
        ("store.listPaymentProviders", "none"),
        ("companies.myCompanies", "user"),
        ("companies.myMemberships", "user"),
        ("companies.companyPeople", "user"),
        ("companies.setPersonRole", "user"),
        ("companies.setPersonName", "user"),
        ("companies.setPersonLimit", "user"),
        ("companies.clearPersonLimit", "user"),
        ("companies.removePerson", "user"),
        ("companies.companyInvitations", "user"),
        ("companies.invitePerson", "user"),
        ("companies.withdrawInvitation", "user"),
        ("companies.lookAtInvitation", "none"),
        ("companies.acceptInvitation", "user"),
        ("store.companyPrices", "user"),
        ("store.quoteCompanyCart", "user"),
        ("store.productsByCode", "none"),
        ("store.companyOrders", "user"),
        ("store.companyOrder", "user"),
        ("store.askCompanyApproval", "user"),
        ("store.myCompanyApprovals", "user"),
        ("store.myCompanyApproval", "user"),
        ("store.reviseCompanyApproval", "user"),
        ("store.withdrawCompanyApproval", "user"),
        ("store.companyApprovals", "user"),
        ("store.waitingCompanyApprovals", "user"),
        ("store.companyApproval", "user"),
        ("store.decideCompanyApproval", "user"),
        ("store.startCheckout", "user"),
        ("store.beginPayment", "user"),
        ("store.myOrders", "user"),
        ("store.getMyOrder", "user"),
        ("store.cancelOrder", "user"),
        ("store.putCardOnOrder", "user"),
        ("store.takeCardOffOrder", "user"),
        ("store.payOrderWithCard", "user"),
        ("giftcards.myCards", "user"),
        ("giftcards.addCard", "user"),
        ("giftcards.cardHistory", "user"),
        ("giftcards.selling", "none"),
        ("giftcards.buyCard", "user"),
        ("giftcards.purchase", "user"),
        ("giftcards.myPurchases", "user"),
        ("giftcards.sendAgain", "user"),
        ("accounts.me", "user"),
        ("accounts.customerProfile", "user"),
        ("accounts.updateCustomerProfile", "user"),
        ("accounts.listSessions", "user"),
        ("accounts.revokeSession", "user"),
        ("accounts.beginDelete", "user"),
        ("accounts.deleteAccount", "user"),
        ("payments.providerStatus", "none"),
        ("payments.savingConsent", "none"),
        ("payments.startSaving", "user"),
        ("payments.saving", "user"),
        ("payments.myMethods", "user"),
        ("payments.removeMethod", "user"),
        ("subscriptions.listOffers", "none"),
        ("subscriptions.startConsent", "none"),
        ("subscriptions.deliveryPrice", "user"),
        ("subscriptions.startSubscription", "user"),
        ("subscriptions.mySubscriptions", "user"),
        ("subscriptions.changeSubscription", "user"),
        ("subscriptions.keptPrice", "user"),
        ("subscriptions.skipDelivery", "user"),
        ("subscriptions.pauseSubscription", "user"),
        ("subscriptions.resumeSubscription", "user"),
        ("subscriptions.endSubscription", "user"),
        ("loyalty.myPoints", "user"),
        ("loyalty.myHistory", "user"),
        ("loyalty.orderPoints", "user"),
        ("shipping.myAddresses", "user"),
        ("shipping.addAddress", "user"),
        ("shipping.updateAddress", "user"),
        ("shipping.deleteAddress", "user"),
        ("shipping.setAddress", "user"),
        ("shipping.searchLockers", "none"),
        ("shipping.getMyShipment", "user"),
        ("shipping.myReturns", "user"),
        ("shipping.askReturn", "user"),
        ("shipping.withdrawReturn", "user"),
        ("shipping.chooseOnProblem", "user"),
        ("opinions.listReviews", "none"),
        ("opinions.myReview", "user"),
        ("opinions.saveReview", "user"),
        ("opinions.deleteReview", "user"),
        ("wishes.myList", "user"),
        ("wishes.addWish", "user"),
        ("wishes.removeWish", "user"),
        ("wishes.importWishes", "user"),
        ("wishes.myAlerts", "user"),
        ("wishes.askAlert", "user"),
        ("wishes.stopAlert", "user"),
        ("wishes.stopAlertsByLink", "none"),
    ];
    assert_eq!(policy.split(',').collect::<Vec<_>>(), pinned.map(|(method, _)| method));
    for (method, auth) in pinned {
        let op = opscatalog::OPERATIONS
            .iter()
            .find(|op| op.method == method)
            .unwrap_or_else(|| panic!("{method} is not a served operation"));
        assert_eq!(
            op.auth, auth,
            "{method}: the catalogue answers a visitor who is not signed in, a customer's own operation only a user"
        );
    }
}

/// Every entry in the client policy is a `<prefix>.<method>` wire name (a single dot,
/// non-empty halves) — guards against a stray comma/space creeping into the const.
#[test]
fn dev_client_policy_entries_are_wire_methods() {
    for m in DEV_CLIENT_POLICY.split(',') {
        let (prefix, method) = m.split_once('.').unwrap_or_else(|| panic!("no dot in {m:?}"));
        assert!(!prefix.is_empty() && !method.is_empty(), "malformed method {m:?}");
        assert_eq!(m.trim(), m, "stray whitespace in {m:?}");
    }
}

/// Every entry names an operation that is actually served. The shape check above
/// passes for any well-formed string, so a renamed op (`accounts.loginEpic` ->
/// `accounts.loginFederated`) would leave this hand-maintained const stale with no
/// gate red — the only symptom being a runtime 403 for `dev-key-client`.
/// `opscatalog::OPERATIONS` is the method authority; its freshness against the live op
/// surface is gated by `opscatalog-gen`'s `the_committed_catalog_is_fresh` test and by
/// verifyctl's `codegen-freshness` stage, so this test holds only while that one is green.
#[test]
fn dev_client_policy_entries_exist_in_the_op_catalog() {
    let catalog: std::collections::BTreeSet<&str> = opscatalog::OPERATIONS.iter().map(|op| op.method).collect();
    for m in DEV_CLIENT_POLICY.split(',') {
        assert!(
            catalog.contains(m),
            "dev-client policy names {m:?}, which is not a served operation — \
             DEV_CLIENT_POLICY drifted from opscatalog::OPERATIONS"
        );
    }
}

/// User-facing ops deliberately OUTSIDE the dev-client role, each with the reason the
/// reverse containment below demands instead of a silent omission.
const DEV_CLIENT_EXCLUDED: &[(&str, &str)] = &[
    (
        "match.report",
        "the trusted-server op: dev-key-client must be DENIED it, which is the split-proof \
         harness's real api-key negative case (K-series)",
    ),
    (
        "review.reportStatus",
        "a CI job reports with a key of its own, limited to this op",
    ),
    ("lorehub.commitChange", PORTAL_ONLY),
    ("lorehub.reviewerCandidates", PORTAL_ONLY),
    ("review.setRequiredChecks", PORTAL_ONLY),
    ("review.revisionStatuses", PORTAL_ONLY),
    ("review.publicRevisionStatuses", PORTAL_ONLY),
    ("review.setBranchApprovals", PORTAL_ONLY),
    ("review.setPathOwners", PORTAL_ONLY),
    ("review.askOwners", PORTAL_ONLY),
    ("review.mergeNow", PORTAL_ONLY),
    ("review.updateBranch", PORTAL_ONLY),
    ("review.applySuggestion", PORTAL_ONLY),
    ("review.proposeChange", PORTAL_ONLY),
    ("review.setBranchCleanup", PORTAL_ONLY),
    ("review.deleteSourceBranches", PORTAL_ONLY),
    ("review.mergedBySource", PORTAL_ONLY),
    ("review.publicMergedBySource", PORTAL_ONLY),
    ("review.saveDraft", PORTAL_ONLY),
    ("review.deleteDraft", PORTAL_ONLY),
    ("review.drafts", PORTAL_ONLY),
    ("accounts.customerProfile", STOREFRONT_ONLY),
    ("accounts.updateCustomerProfile", STOREFRONT_ONLY),
    ("shipping.myAddresses", STOREFRONT_ONLY),
    ("shipping.addAddress", STOREFRONT_ONLY),
    ("shipping.updateAddress", STOREFRONT_ONLY),
    ("shipping.deleteAddress", STOREFRONT_ONLY),
    ("shipping.searchLockers", STOREFRONT_ONLY),
    ("shipping.getMyShipment", STOREFRONT_ONLY),
    ("shipping.myReturns", STOREFRONT_ONLY),
    ("shipping.askReturn", STOREFRONT_ONLY),
    ("shipping.withdrawReturn", STOREFRONT_ONLY),
    ("shipping.chooseOnProblem", STOREFRONT_ONLY),
    ("opinions.listReviews", STOREFRONT_ONLY),
    ("opinions.myReview", STOREFRONT_ONLY),
    ("opinions.saveReview", STOREFRONT_ONLY),
    ("opinions.deleteReview", STOREFRONT_ONLY),
    ("wishes.myList", STOREFRONT_ONLY),
    ("wishes.addWish", STOREFRONT_ONLY),
    ("wishes.removeWish", STOREFRONT_ONLY),
    ("wishes.importWishes", STOREFRONT_ONLY),
    ("wishes.myAlerts", STOREFRONT_ONLY),
    ("wishes.askAlert", STOREFRONT_ONLY),
    ("wishes.stopAlert", STOREFRONT_ONLY),
    ("wishes.stopAlertsByLink", STOREFRONT_ONLY),
    ("companies.myCompanies", STOREFRONT_ONLY),
    ("companies.myMemberships", STOREFRONT_ONLY),
    ("companies.companyPeople", STOREFRONT_ONLY),
    ("companies.setPersonRole", STOREFRONT_ONLY),
    ("companies.setPersonName", STOREFRONT_ONLY),
    ("companies.setPersonLimit", STOREFRONT_ONLY),
    ("companies.clearPersonLimit", STOREFRONT_ONLY),
    ("companies.removePerson", STOREFRONT_ONLY),
    ("companies.companyInvitations", STOREFRONT_ONLY),
    ("companies.invitePerson", STOREFRONT_ONLY),
    ("companies.withdrawInvitation", STOREFRONT_ONLY),
    ("companies.lookAtInvitation", STOREFRONT_ONLY),
    ("companies.acceptInvitation", STOREFRONT_ONLY),
    ("payments.providerStatus", STOREFRONT_ONLY),
    ("payments.savingConsent", STOREFRONT_ONLY),
    ("payments.startSaving", STOREFRONT_ONLY),
    ("payments.saving", STOREFRONT_ONLY),
    ("payments.myMethods", STOREFRONT_ONLY),
    ("payments.removeMethod", STOREFRONT_ONLY),
    ("subscriptions.listOffers", STOREFRONT_ONLY),
    ("subscriptions.startConsent", STOREFRONT_ONLY),
    ("subscriptions.deliveryPrice", STOREFRONT_ONLY),
    ("subscriptions.startSubscription", STOREFRONT_ONLY),
    ("subscriptions.mySubscriptions", STOREFRONT_ONLY),
    ("subscriptions.changeSubscription", STOREFRONT_ONLY),
    ("subscriptions.keptPrice", STOREFRONT_ONLY),
    ("subscriptions.skipDelivery", STOREFRONT_ONLY),
    ("subscriptions.pauseSubscription", STOREFRONT_ONLY),
    ("subscriptions.resumeSubscription", STOREFRONT_ONLY),
    ("subscriptions.endSubscription", STOREFRONT_ONLY),
    ("giftcards.myCards", STOREFRONT_ONLY),
    ("giftcards.cardHistory", STOREFRONT_ONLY),
    ("giftcards.addCard", STOREFRONT_ONLY),
    ("giftcards.selling", STOREFRONT_ONLY),
    ("giftcards.buyCard", STOREFRONT_ONLY),
    ("giftcards.purchase", STOREFRONT_ONLY),
    ("giftcards.myPurchases", STOREFRONT_ONLY),
    ("giftcards.sendAgain", STOREFRONT_ONLY),
    ("loyalty.myPoints", STOREFRONT_ONLY),
    ("loyalty.myHistory", STOREFRONT_ONLY),
    ("loyalty.orderPoints", STOREFRONT_ONLY),
];

const STOREFRONT_ONLY: &str = "the dev role's policy is at its size cap; dev-key-storefront reaches it";

const PORTAL_ONLY: &str = "the dev role's policy is at its size cap; the portal's own key holds this op";

/// The converse of the containment above, and the drift this module could not otherwise
/// see: a NEW `#[http]` op is reachable through the gateway the moment it is contributed
/// (the user allow-list is derived from ops, not hand-listed), so forgetting it in
/// `DEV_CLIENT_POLICY` leaves every gate green and only a runtime 403 for
/// `dev-key-client` in both topologies. Every catalog op must be either in the policy or
/// in [`DEV_CLIENT_EXCLUDED`] with its rationale.
#[test]
fn user_facing_catalog_ops_are_all_in_the_dev_client_policy() {
    let policy: std::collections::BTreeSet<&str> = DEV_CLIENT_POLICY.split(',').collect();
    let excluded: std::collections::BTreeSet<&str> = DEV_CLIENT_EXCLUDED
        .iter()
        .chain(STORE_READS_EXCLUDED)
        .map(|(m, _)| *m)
        .collect();
    for op in opscatalog::OPERATIONS {
        assert!(
            matches!(op.auth, "none" | "user"),
            "{} carries auth {:?}, an identity class this test has never reviewed against \
             the dev-client role — decide whether dev-key-client should reach it",
            op.method,
            op.auth
        );
        if excluded.contains(op.method) {
            assert!(
                !policy.contains(op.method),
                "{} is listed in DEV_CLIENT_EXCLUDED yet present in DEV_CLIENT_POLICY",
                op.method
            );
            continue;
        }
        assert!(
            policy.contains(op.method),
            "{} is a user-facing operation the gateway dispatches, but DEV_CLIENT_POLICY \
             does not grant it — add it, or add it to DEV_CLIENT_EXCLUDED with the reason",
            op.method
        );
    }
    let catalog: std::collections::BTreeSet<&str> = opscatalog::OPERATIONS.iter().map(|op| op.method).collect();
    for (method, _) in DEV_CLIENT_EXCLUDED.iter().chain(STORE_READS_EXCLUDED) {
        assert!(
            catalog.contains(method),
            "DEV_CLIENT_EXCLUDED names {method:?}, which is no longer a served operation — \
             remove the stale exception"
        );
    }
}

/// The store's part of [`DEV_CLIENT_EXCLUDED`]: with these the policy is over
/// `store::MAX_POLICY_BYTES`, which a CHECK on the live `apikeys.roles` repeats.
const STORE_READS_EXCLUDED: &[(&str, &str)] = &[
    ("store.listFamilies", STOREFRONT_ONLY),
    ("store.getFamily", STOREFRONT_ONLY),
    ("store.familyCards", STOREFRONT_ONLY),
    ("store.listDeliveryMethods", STOREFRONT_ONLY),
    ("store.checkProducts", STOREFRONT_ONLY),
    ("store.quoteCart", STOREFRONT_ONLY),
    ("store.companyPrices", STOREFRONT_ONLY),
    ("store.quoteCompanyCart", STOREFRONT_ONLY),
    ("store.productsByCode", STOREFRONT_ONLY),
    ("store.companyOrders", STOREFRONT_ONLY),
    ("store.companyOrder", STOREFRONT_ONLY),
    ("store.askCompanyApproval", STOREFRONT_ONLY),
    ("store.myCompanyApprovals", STOREFRONT_ONLY),
    ("store.myCompanyApproval", STOREFRONT_ONLY),
    ("store.reviseCompanyApproval", STOREFRONT_ONLY),
    ("store.withdrawCompanyApproval", STOREFRONT_ONLY),
    ("store.companyApprovals", STOREFRONT_ONLY),
    ("store.waitingCompanyApprovals", STOREFRONT_ONLY),
    ("store.companyApproval", STOREFRONT_ONLY),
    ("store.decideCompanyApproval", STOREFRONT_ONLY),
    ("store.listPaymentProviders", STOREFRONT_ONLY),
    ("store.cancelOrder", STOREFRONT_ONLY),
    ("store.putCardOnOrder", STOREFRONT_ONLY),
    ("store.takeCardOffOrder", STOREFRONT_ONLY),
    ("store.payOrderWithCard", STOREFRONT_ONLY),
];

// ---- Integration: the Keys capability over the live store ------------------

#[tokio::test]
async fn capability_lookup_known_unknown_revoked() {
    let _guard = db_test_lock().await;
    let Some(pool) = test_pool().await else { return };
    let svc = Service {
        store: Store { pool: pool.clone() },
    };
    let base = unique_name(&pool).await;
    let role = format!("{base}-role");
    let key = format!("{base}-key");
    svc.store.create_role(&role, "accounts.login").await.unwrap();
    let (secret, _prefix) = svc.store.create_key(&key, &role, "tester").await.unwrap();

    // Known → Ok(Some(record)) with the resolved ROLE policy.
    assert_eq!(
        svc.lookup_key(secret.clone()).await.unwrap(),
        Some(apikeysapi::KeyRecord {
            name: key.clone(),
            policy: "accounts.login".into()
        })
    );
    // Unknown → Ok(None).
    assert_eq!(svc.lookup_key(format!("{base}-nope")).await.unwrap(), None);
    // Revoked → Ok(None).
    svc.store.revoke_key(&key).await.unwrap();
    assert_eq!(svc.lookup_key(secret).await.unwrap(), None);

    cleanup(&pool, &base).await;
}

/// The dev-seed MECHANISM (test-prefixed, never touching the shared harness rows): a KNOWN
/// plaintext secret resolves via its stored SHA-256 digest to the role's policy — the same
/// path `X-Api-Key: dev-key-server` takes (splitproof K3/K4 + smoke depend on it).
#[tokio::test]
async fn dev_seed_mechanism_known_secret_resolves_role_policy() {
    let _guard = db_test_lock().await;
    let Some(pool) = test_pool().await else { return };
    let svc = Service {
        store: Store { pool: pool.clone() },
    };
    let base = unique_name(&pool).await;
    let server_role = format!("{base}-server");
    let client_role = format!("{base}-client");
    let server_key = format!("{base}-server-key");
    let client_key = format!("{base}-client-key");
    let server_secret = format!("{base}-dev-key-server");
    let client_secret = format!("{base}-dev-key-client");

    svc.store.upsert_seed_role(&server_role, "full").await.unwrap();
    svc.store
        .upsert_seed_role(&client_role, DEV_CLIENT_POLICY)
        .await
        .unwrap();
    svc.store
        .upsert_seed_key(&server_key, &server_secret, &server_role)
        .await
        .unwrap();
    svc.store
        .upsert_seed_key(&client_key, &client_secret, &client_role)
        .await
        .unwrap();

    // The server key resolves to `full`.
    assert_eq!(svc.lookup_key(server_secret).await.unwrap().unwrap().policy, "full");
    // The client key resolves and does NOT authorize match.report.
    let client = svc.lookup_key(client_secret).await.unwrap().unwrap();
    assert!(!client.policy.split(',').any(|m| m == "match.report"));

    cleanup(&pool, &base).await;
}
