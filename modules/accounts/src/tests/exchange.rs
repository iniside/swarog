//! The token exchange grant (RFC 8693) at `POST /accounts/oidc/token` against the live
//! database, with a fake authz query answering `resource_access` (the client credentials tests
//! share it). A child of `tests` so it reuses that module's live-DB harness. Which resource authz grants, and with which actions, is
//! authz's own test; here each answer and refusal maps to its token error.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use accountsapi::grant_types::{AUTHORIZATION_CODE, PASSWORD, REFRESH_TOKEN, TOKEN_EXCHANGE};
use accountsapi::{Session, TOKEN_TYPE_ACCESS};
use authzapi::{
    Actions, AuthzQuery, HoldersPage, Principal, PrincipalKind, ResourceAccess, ResourceGrant, Resources, RoleInfo,
};
use opsapi::Error;

use super::hosted_login::serve_default;
use super::token::{assert_error, exchange as code_form, issue, json, post, refresh_used, set, token_client, SECRET};
use super::*;
use crate::jwt::{AccessClaims, ResourceAnswer, Tokens};
use crate::providers::ProviderConfig;
use crate::store::Revocation;

const RESOURCE: &str = "https://lore.example/repos/0123abcd";

/// A resource audience of its own, so no client row of a parallel test carries it.
fn resource_audience() -> String {
    format!("https://lore.example/{}", suffix())
}

fn grant() -> ResourceGrant {
    ResourceGrant {
        resource_id: "urc-0123abcd".to_string(),
        permission: vec!["read".to_string(), "write".to_string()],
    }
}

fn granted(audience: &str) -> Answer {
    Answer::Access(ResourceAccess::Granted {
        audience: audience.to_string(),
        root_domains: Vec::new(),
        grant: grant(),
    })
}

/// The root domains a Granted answer of [`a_granted_resource_mints_its_token_for_the_subject`] carries.
const ROOT_DOMAINS: [&str; 2] = ["lore.example", "example.net"];

/// An answer of [`grant`] for Swarog's own audience, which only a direct mint can carry.
fn swarog_answer() -> ResourceAnswer {
    let audience = accountsapi::SWAROG_AUDIENCE.to_string();
    ResourceAnswer {
        audience,
        root_domains: Vec::new(),
        grant: Some(grant()),
    }
}

/// What the fake answers.
pub(super) enum Answer {
    Access(ResourceAccess),
    Fail(fn() -> Error),
}

pub(super) type During = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// An authz query whose `resource_access` and `audience_access` record the question, each in its
/// own list, run the test's `during` hook while the grant waits on them, then answer what the test
/// set.
pub(super) struct FakeAuthz {
    answer: Mutex<Answer>,
    asked: Mutex<Vec<(Principal, String)>>,
    asked_audience: Mutex<Vec<(Principal, String)>>,
    during: Mutex<Option<During>>,
}

impl FakeAuthz {
    pub(super) fn answering(answer: Answer) -> Arc<FakeAuthz> {
        Arc::new(FakeAuthz {
            answer: Mutex::new(answer),
            asked: Mutex::new(Vec::new()),
            asked_audience: Mutex::new(Vec::new()),
            during: Mutex::new(None),
        })
    }

    pub(super) fn answer(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }

    pub(super) fn during(&self, during: During) {
        *self.during.lock().unwrap() = Some(during);
    }

    /// The `resource_access` questions.
    pub(super) fn asked(&self) -> Vec<(Principal, String)> {
        self.asked.lock().unwrap().clone()
    }

    /// The `audience_access` questions.
    pub(super) fn asked_audience(&self) -> Vec<(Principal, String)> {
        self.asked_audience.lock().unwrap().clone()
    }

    async fn reply(
        &self,
        asked: &Mutex<Vec<(Principal, String)>>,
        principal: Principal,
        target: String,
    ) -> Result<ResourceAccess, Error> {
        asked.lock().unwrap().push((principal, target));
        let during = self.during.lock().unwrap().clone();
        if let Some(during) = during {
            during().await;
        }
        match &*self.answer.lock().unwrap() {
            Answer::Access(access) => Ok(access.clone()),
            Answer::Fail(error) => Err(error()),
        }
    }
}

#[async_trait::async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        unreachable!("the token endpoint asks only resource_access and audience_access")
    }

    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        unreachable!("the token endpoint asks only resource_access and audience_access")
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the token endpoint asks only resource_access and audience_access")
    }

    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        unreachable!("the token endpoint asks only resource_access and audience_access")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the token endpoint asks only resource_access and audience_access")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("the token endpoint asks only resource_access and audience_access")
    }

    async fn grants_of(
        &self,
        _: Principal,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<authzapi::GrantsPage, Error> {
        unreachable!("the token endpoint asks only resource_access and audience_access")
    }

    async fn resource_access(&self, principal: Principal, resource: String) -> Result<ResourceAccess, Error> {
        self.reply(&self.asked, principal, resource).await
    }

    async fn audience_access(&self, principal: Principal, audience: String) -> Result<ResourceAccess, Error> {
        self.reply(&self.asked_audience, principal, audience).await
    }
}

/// A wired service asking `fake`, served, and a public client of the Swarog audience listing
/// the password grant (to get a subject) and the exchange.
struct Setup {
    _ctx: Context,
    svc: Arc<Service>,
    base: String,
    fake: Arc<FakeAuthz>,
    client_id: String,
}

async fn setup(pool: &PgPool, answer: Answer) -> Setup {
    let (ctx, svc) = wired(pool).await;
    let fake = FakeAuthz::answering(answer);
    let query: Arc<dyn AuthzQuery> = fake.clone();
    assert!(svc.authz.set(query).is_ok(), "a fresh service holds no authz query");
    let base = serve_default(svc.clone()).await;
    let client_id = insert_client(pool, &[PASSWORD, REFRESH_TOKEN, TOKEN_EXCHANGE]).await;
    Setup {
        _ctx: ctx,
        svc,
        base,
        fake,
        client_id,
    }
}

/// A new user registered through `client_id`: its session's access token is a subject of
/// that client.
async fn subject(svc: &Service, client_id: &str) -> Session {
    let email = format!("exchange-{}@test.local", suffix().to_ascii_lowercase());
    svc.register(email, "pw".into(), "Exchange".into(), client_id.to_string())
        .await
        .unwrap()
}

fn exchange_form<'a>(client_id: &'a str, subject: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("grant_type", TOKEN_EXCHANGE),
        ("client_id", client_id),
        ("subject_token", subject),
        ("subject_token_type", TOKEN_TYPE_ACCESS),
        ("resource", RESOURCE),
    ]
}

fn user(user_id: &str) -> Principal {
    Principal {
        kind: PrincipalKind::User,
        id: user_id.to_string(),
    }
}

async fn access_expires_at(pool: &PgPool, family_id: &str) -> String {
    sqlx::query_scalar("SELECT access_expires_at::text FROM accounts.token_families WHERE id = $1::uuid")
        .bind(family_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A Granted answer mints an `at+jwt` of authz's audience carrying its root domains and grant as
/// is, for the subject's user, client, family and handle, never past the subject's `exp`; the answer
/// has the exchange's token type and no refresh or id token, and the family's refresh token and
/// access expiry are left as they were.
#[tokio::test(flavor = "multi_thread")]
async fn a_granted_resource_mints_its_token_for_the_subject() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let root_domains = ROOT_DOMAINS.map(String::from).to_vec();
    let answer = ResourceAccess::Granted {
        audience: audience.clone(),
        root_domains,
        grant: grant(),
    };
    let s = setup(&pool, Answer::Access(answer)).await;
    let session = subject(&s.svc, &s.client_id).await;
    let subject_claims = unverified_claims(&session.token);
    let family = subject_claims["sid"].as_str().unwrap().to_string();
    let expiry = access_expires_at(&pool, &family).await;

    let resp = post(&s.base, &exchange_form(&s.client_id, &session.token), None).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let body = json(resp).await;
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["issued_token_type"], TOKEN_TYPE_ACCESS);
    for absent in ["refresh_token", "id_token", "scope"] {
        assert!(body.get(absent).is_none(), "no {absent}: {body}");
    }
    let token = body["access_token"].as_str().unwrap();
    let claims = unverified_claims(token);
    assert_eq!(claims["aud"], audience.as_str());
    assert_eq!(
        claims["resources"],
        serde_json::json!([{ "resource_id": "urc-0123abcd", "permission": ["read", "write"] }])
    );
    for same in ["iss", "sub", "client_id", "sid", "preferred_username"] {
        assert_eq!(claims[same], subject_claims[same], "{same}");
    }
    assert_eq!(
        claims["root_domains"],
        serde_json::json!(ROOT_DOMAINS),
        "authz's root domains, not the subject's"
    );
    assert!(
        claims["exp"].as_i64().unwrap() <= subject_claims["exp"].as_i64().unwrap(),
        "never past the subject"
    );
    assert_eq!(
        body["expires_in"].as_i64().unwrap(),
        claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap()
    );
    assert_eq!(s.fake.asked(), [(user(&session.user_id), RESOURCE.to_string())]);
    assert!(
        s.svc.tokens.verify_access(token).await.unwrap().is_none(),
        "never a Swarog bearer"
    );
    assert!(
        !refresh_used(&pool, &session.refresh_token).await,
        "the refresh token is untouched"
    );
    assert_eq!(
        access_expires_at(&pool, &family).await,
        expiry,
        "the family's access expiry is untouched"
    );

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &s.client_id).await;
}

/// authz is asked with no accounts row locked: while the fake answers, another connection takes
/// the subject's user, family and client rows FOR UPDATE NOWAIT, which any FOR KEY SHARE an
/// open exchange transaction held would refuse.
#[tokio::test(flavor = "multi_thread")]
async fn authz_is_asked_outside_any_accounts_transaction() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, granted(&resource_audience())).await;
    let session = subject(&s.svc, &s.client_id).await;
    let family = unverified_claims(&session.token)["sid"].as_str().unwrap().to_string();
    let probes: Arc<Mutex<Vec<String>>> = Arc::default();
    let (probe_pool, seen, user, client_id) = (
        pool.clone(),
        probes.clone(),
        session.user_id.clone(),
        s.client_id.clone(),
    );
    s.fake.during(Arc::new(move || {
        let (pool, seen, user, family, client_id) = (
            probe_pool.clone(),
            seen.clone(),
            user.clone(),
            family.clone(),
            client_id.clone(),
        );
        Box::pin(async move {
            let mut tx = pool.begin().await.unwrap();
            for (what, sql, id) in [
                (
                    "client",
                    "SELECT 1 FROM accounts.oidc_clients WHERE client_id = $1 FOR UPDATE NOWAIT",
                    client_id,
                ),
                (
                    "user",
                    "SELECT 1 FROM accounts.users WHERE id = $1::uuid FOR UPDATE NOWAIT",
                    user,
                ),
                (
                    "family",
                    "SELECT 1 FROM accounts.token_families WHERE id = $1::uuid FOR UPDATE NOWAIT",
                    family,
                ),
            ] {
                let taken = sqlx::query(sql).bind(id).execute(&mut *tx).await;
                seen.lock().unwrap().push(format!(
                    "{what}: {}",
                    taken.map_or_else(|e| e.to_string(), |_| "free".to_string())
                ));
                if seen.lock().unwrap().last().is_some_and(|p| !p.ends_with("free")) {
                    break;
                }
            }
            tx.rollback().await.unwrap();
        })
    }));

    let resp = post(&s.base, &exchange_form(&s.client_id, &session.token), None).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(*probes.lock().unwrap(), ["client: free", "user: free", "family: free"]);

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &s.client_id).await;
}

/// NotAResource is `invalid_target`, Denied `access_denied`, a list-only answer (authz never
/// gives one for a resource) `server_error`, and every authz error, or no authz query at all,
/// `temporarily_unavailable`.
#[tokio::test(flavor = "multi_thread")]
async fn each_authz_answer_maps_to_its_token_error() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, Answer::Access(ResourceAccess::NotAResource)).await;
    let session = subject(&s.svc, &s.client_id).await;
    let form = exchange_form(&s.client_id, &session.token);
    let listing = ResourceAccess::Listing {
        audience: resource_audience(),
        root_domains: Vec::new(),
    };
    let cases: [(Answer, u16, &str, &str); 7] = [
        (
            Answer::Access(ResourceAccess::NotAResource),
            400,
            "invalid_target",
            "not a resource",
        ),
        (Answer::Access(ResourceAccess::Denied), 400, "access_denied", "denied"),
        (Answer::Access(listing), 500, "server_error", "list-only"),
        (
            Answer::Fail(|| Error::unavailable("authz down")),
            503,
            "temporarily_unavailable",
            "unavailable",
        ),
        (
            Answer::Fail(|| Error::internal("authz broke")),
            503,
            "temporarily_unavailable",
            "internal",
        ),
        (
            Answer::Fail(|| Error::not_found("no such kind")),
            503,
            "temporarily_unavailable",
            "not found",
        ),
        (
            Answer::Fail(|| Error::invalid("refused")),
            503,
            "temporarily_unavailable",
            "invalid",
        ),
    ];
    for (n, (answer, status, error, case)) in cases.into_iter().enumerate() {
        s.fake.answer(answer);
        assert_error(post(&s.base, &form, None).await, status, error, case).await;
        assert_eq!(s.fake.asked().len(), n + 1, "{case}: authz asked once");
    }

    let (_ctx, no_authz) = wired(&pool).await;
    let base = serve_default(no_authz).await;
    assert_error(
        post(&base, &form, None).await,
        503,
        "temporarily_unavailable",
        "no authz query",
    )
    .await;

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &s.client_id).await;
}

/// An answer whose audience is the Swarog audience or another client's is refused
/// (`temporarily_unavailable`), so no minted token passes a relying party's audience check; an
/// audience no client carries mints.
#[tokio::test(flavor = "multi_thread")]
async fn an_audience_a_client_carries_is_never_minted() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, granted(accountsapi::SWAROG_AUDIENCE)).await;
    let session = subject(&s.svc, &s.client_id).await;
    let form = exchange_form(&s.client_id, &session.token);
    assert_error(
        post(&s.base, &form, None).await,
        503,
        "temporarily_unavailable",
        "the Swarog audience",
    )
    .await;

    let audience = resource_audience();
    let relying_party = insert_client_for(&pool, &[AUTHORIZATION_CODE], &audience, &[]).await;
    s.fake.answer(granted(&audience));
    assert_error(
        post(&s.base, &form, None).await,
        503,
        "temporarily_unavailable",
        "a client's audience",
    )
    .await;

    delete_client(&pool, &relying_party).await;
    assert_eq!(
        post(&s.base, &form, None).await.status(),
        200,
        "the same audience once no client carries it"
    );

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &s.client_id).await;
}

/// An answer whose audience is not a web audience is refused (`temporarily_unavailable`) and mints
/// nothing, though no client carries it; a web audience on the same request mints.
#[tokio::test(flavor = "multi_thread")]
async fn an_audience_that_is_not_web_is_never_minted() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, granted(&format!("lore-{}", suffix()))).await;
    let session = subject(&s.svc, &s.client_id).await;
    let form = exchange_form(&s.client_id, &session.token);
    assert_error(
        post(&s.base, &form, None).await,
        503,
        "temporarily_unavailable",
        "not a web audience",
    )
    .await;

    s.fake.answer(granted(&resource_audience()));
    assert_eq!(post(&s.base, &form, None).await.status(), 200, "a web audience mints");

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &s.client_id).await;
}

/// A request of the wrong shape is refused before authz is asked: a subject type other than an
/// access token, a requested type other than one, no subject token, a `scope`, no or two
/// `resource`s.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_request_is_refused_before_authz() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, granted(&resource_audience())).await;
    let session = subject(&s.svc, &s.client_id).await;
    let form = || exchange_form(&s.client_id, &session.token);
    let id_token = "urn:ietf:params:oauth:token-type:id_token";
    let mut two_resources = form();
    two_resources.push(("resource", "https://lore.example/repos/abcd"));
    let cases = [
        (
            set(form(), "subject_token_type", Some(id_token)),
            "invalid_request",
            "an id_token subject type",
        ),
        (
            set(form(), "subject_token_type", None),
            "invalid_request",
            "no subject type",
        ),
        (
            set(form(), "requested_token_type", Some(id_token)),
            "invalid_request",
            "an id_token requested",
        ),
        (
            set(form(), "subject_token", None),
            "invalid_request",
            "no subject token",
        ),
        (set(form(), "scope", Some("openid")), "invalid_scope", "a scope"),
        (set(form(), "resource", None), "invalid_target", "no resource"),
        (two_resources, "invalid_request", "two resources"),
    ];
    for (form, error, case) in cases {
        assert_error(post(&s.base, &form, None).await, 400, error, case).await;
    }
    assert!(s.fake.asked().is_empty(), "authz never asked: {:?}", s.fake.asked());

    let requested = set(form(), "requested_token_type", Some(TOKEN_TYPE_ACCESS));
    assert_eq!(
        post(&s.base, &requested, None).await.status(),
        200,
        "an access token requested"
    );

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &s.client_id).await;
}

/// A subject that is not a token of this client, a minted resource token, one of a revoked
/// family, or one whose user was deleted is `invalid_grant`; only the last reaches authz, its
/// absence found by the mint transaction.
#[tokio::test(flavor = "multi_thread")]
async fn a_subject_that_may_not_be_exchanged_is_invalid_grant() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, granted(&resource_audience())).await;
    let other_client = insert_client(&pool, &[PASSWORD, TOKEN_EXCHANGE]).await;
    let others = subject(&s.svc, &other_client).await;
    let revoked = subject(&s.svc, &s.client_id).await;
    let deleted = subject(&s.svc, &s.client_id).await;
    let minter = subject(&s.svc, &s.client_id).await;

    // A resource token signed for the client's own audience: only its `resources` refuses it.
    let minter_claims: AccessClaims = serde_json::from_value(unverified_claims(&minter.token)).unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let (minted, _) = s
        .svc
        .tokens
        .mint_resource(&mut conn, &minter_claims, swarog_answer(), Tokens::unix_now())
        .await
        .unwrap();
    let family = unverified_claims(&revoked.token)["sid"].as_str().unwrap().to_string();
    s.svc
        .store
        .insert_revocation_tx(&mut conn, Revocation::Family(&family))
        .await
        .unwrap();
    drop(conn);
    cleanup_user(&pool, &deleted.user_id).await;

    for (token, case) in [
        (others.token.as_str(), "another client's subject"),
        (minted.as_str(), "a minted resource token"),
        (revoked.token.as_str(), "a revoked family"),
        ("not-a-jwt", "not a token"),
    ] {
        assert_error(
            post(&s.base, &exchange_form(&s.client_id, token), None).await,
            400,
            "invalid_grant",
            case,
        )
        .await;
    }
    assert!(s.fake.asked().is_empty(), "refused before authz: {:?}", s.fake.asked());
    let form = exchange_form(&s.client_id, &deleted.token);
    assert_error(post(&s.base, &form, None).await, 400, "invalid_grant", "a deleted user").await;
    assert_eq!(s.fake.asked(), [(user(&deleted.user_id), RESOURCE.to_string())]);

    for session in [others, revoked, minter] {
        cleanup_user(&pool, &session.user_id).await;
    }
    delete_client(&pool, &other_client).await;
    delete_client(&pool, &s.client_id).await;
}

/// A subject is exchangeable strictly before its `exp`, never at it.
#[tokio::test(flavor = "multi_thread")]
async fn a_subject_at_its_exp_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, granted(&resource_audience())).await;
    let session = subject(&s.svc, &s.client_id).await;
    let exp = unverified_claims(&session.token)["exp"].as_i64().unwrap();
    let verify = |now| {
        s.svc
            .tokens
            .verify_subject(&session.token, accountsapi::SWAROG_AUDIENCE, now)
    };
    assert!(verify(exp - 1).await.unwrap().is_some(), "a second before its exp");
    assert!(verify(exp).await.unwrap().is_none(), "at its exp");
    assert!(verify(exp + 1).await.unwrap().is_none(), "past its exp");

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &s.client_id).await;
}

/// Only a client listing the grant may exchange: a public or a confidential client not listing
/// it is `unauthorized_client`; a client that stops listing it while authz answers is
/// `invalid_grant`.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_client_listing_the_grant_exchanges() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, granted(&resource_audience())).await;
    let session = subject(&s.svc, &s.client_id).await;

    let confidential = token_client(&pool, &[AUTHORIZATION_CODE], true).await;
    let form = set(
        exchange_form(&confidential, &session.token),
        "client_secret",
        Some(SECRET),
    );
    let resp = post(&s.base, &form, None).await;
    assert_error(resp, 400, "unauthorized_client", "a confidential client not listing it").await;
    let unlisted = insert_client(&pool, &[PASSWORD]).await;
    let resp = post(&s.base, &exchange_form(&unlisted, &session.token), None).await;
    assert_error(resp, 400, "unauthorized_client", "a public client not listing it").await;
    assert!(s.fake.asked().is_empty(), "authz never asked: {:?}", s.fake.asked());

    let (dropping_pool, client_id) = (pool.clone(), s.client_id.clone());
    s.fake.during(Arc::new(move || {
        let (pool, client_id) = (dropping_pool.clone(), client_id.clone());
        Box::pin(async move { set_client_grants(&pool, &client_id, &[PASSWORD]).await })
    }));
    let resp = post(&s.base, &exchange_form(&s.client_id, &session.token), None).await;
    assert_error(resp, 400, "invalid_grant", "the grant dropped while authz answered").await;

    cleanup_user(&pool, &session.user_id).await;
    for client_id in [confidential, unlisted, s.client_id.clone()] {
        delete_client(&pool, &client_id).await;
    }
}

/// A confidential client listing the grant exchanges its own access token with its secret, by
/// Basic or in the body; a wrong secret is `invalid_client` and another client's token is
/// `invalid_grant`, both before authz. The grant opens no op-path login: the shared mint
/// predicate still refuses the confidential client a password registration it lists.
#[tokio::test(flavor = "multi_thread")]
async fn a_confidential_client_exchanges_its_own_token_with_its_secret() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let s = setup(&pool, granted(&audience)).await;
    let others = subject(&s.svc, &s.client_id).await;
    let confidential = token_client(&pool, &[AUTHORIZATION_CODE, PASSWORD, TOKEN_EXCHANGE], true).await;
    let code = issue(&s.svc, &confidential, &others.user_id, "openid", None).await;
    let resp = post(&s.base, &code_form(&confidential, &code), Some((&confidential, SECRET))).await;
    assert_eq!(
        resp.status(),
        200,
        "the code grant mints the confidential client's own token"
    );
    let own = json(resp).await["access_token"].as_str().unwrap().to_string();

    let wrong = set(exchange_form(&confidential, &own), "client_secret", Some("cs_wrong"));
    assert_error(
        post(&s.base, &wrong, None).await,
        401,
        "invalid_client",
        "a wrong secret",
    )
    .await;
    let foreign = set(
        exchange_form(&confidential, &others.token),
        "client_secret",
        Some(SECRET),
    );
    assert_error(
        post(&s.base, &foreign, None).await,
        400,
        "invalid_grant",
        "another client's token",
    )
    .await;
    assert!(s.fake.asked().is_empty(), "authz never asked: {:?}", s.fake.asked());

    let body = set(exchange_form(&confidential, &own), "client_secret", Some(SECRET));
    let resp = post(&s.base, &body, None).await;
    assert_eq!(
        resp.status(),
        200,
        "a confidential client exchanges with its secret in the body"
    );
    let claims = unverified_claims(json(resp).await["access_token"].as_str().unwrap());
    assert_eq!(claims["aud"], audience.as_str());
    assert_eq!(claims["client_id"], confidential.as_str());
    assert_eq!(claims["sub"], others.user_id.as_str());
    let resp = post(
        &s.base,
        &exchange_form(&confidential, &own),
        Some((&confidential, SECRET)),
    )
    .await;
    assert_eq!(resp.status(), 200, "and by Basic");
    let user = user(&others.user_id);
    assert_eq!(
        s.fake.asked(),
        [(user.clone(), RESOURCE.to_string()), (user, RESOURCE.to_string())]
    );

    let email = format!("exchange-conf-{}@test.local", suffix().to_ascii_lowercase());
    let e = s
        .svc
        .register(email, "pw".into(), "Conf".into(), confidential.clone())
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        opsapi::Status::Unauthorized,
        "no op-path login for a confidential client"
    );

    cleanup_user(&pool, &others.user_id).await;
    delete_client(&pool, &confidential).await;
    delete_client(&pool, &s.client_id).await;
}

/// `init` takes the authz query from the registry under
/// `authzapi::authz_query_rpc::REGISTRY_KEY`, and the `/token` it mounts asks it.
#[tokio::test(flavor = "multi_thread")]
async fn init_takes_the_authz_query_the_exchange_asks() {
    let Some(pool) = test_pool().await else { return };
    let (_wired_ctx, minter) = wired(&pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let fake = FakeAuthz::answering(granted(&resource_audience()));
    ctx.registry()
        .provide::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY, fake.clone());
    let accounts = Accounts::with_signing_kek(dev_kek());
    accounts.register(&ctx).unwrap();
    let providers = ProviderConfig::from_vars(&BTreeMap::new()).unwrap();
    accounts
        .init_with(
            &ctx,
            providers,
            false,
            Vec::new(),
            accountsapi::DEFAULT_OIDC_ISSUER,
            None,
        )
        .unwrap();
    assert!(accounts.svc().authz.get().is_some(), "init took the authz query");
    let app = ctx.take_router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let client_id = insert_client(&pool, &[PASSWORD, TOKEN_EXCHANGE]).await;
    let session = subject(&minter, &client_id).await;

    let resp = post(&base, &exchange_form(&client_id, &session.token), None).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(fake.asked(), [(user(&session.user_id), RESOURCE.to_string())]);

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &client_id).await;
}
