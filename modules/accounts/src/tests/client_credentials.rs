//! The client credentials grant (RFC 6749 §4.4) at `POST /accounts/oidc/token` against the live
//! database, with the token exchange's fake authz query. A child of `tests` so it reuses that
//! module's live-DB harness. Which grant authz answers a client is authz's own test; here each
//! request shape and each answer maps to its token error, and a Granted answer to the service token.

use accountsapi::grant_types::{AUTHORIZATION_CODE, CLIENT_CREDENTIALS};
use accountsapi::{SubjectKind, TokenVerifier as _, VerifiedSubject, ACCESS_TOKEN_TYP, SWAROG_AUDIENCE};
use authzapi::{AuthzQuery, Principal, PrincipalKind, ResourceAccess, ResourceGrant, MAX_RESOURCE_AUDIENCE_BYTES};
use opsapi::Error;

use super::exchange::{Answer, FakeAuthz};
use super::hosted_login::serve_default;
use super::token::{assert_error, json, post, token_client, SECRET};
use super::*;
use crate::jwt::ACCESS_TTL_SECS;

const RESOURCE: &str = "https://lore.example/repos/0123abcd";

/// A resource server audience of its own, so no client row of a parallel test carries it.
fn resource_audience() -> String {
    format!("https://lore.example/{}", suffix())
}

fn wildcard() -> ResourceGrant {
    ResourceGrant {
        resource_id: "urc-*".to_string(),
        permission: vec!["read".to_string(), "write".to_string()],
    }
}

fn granted(audience: &str, grant: ResourceGrant) -> Answer {
    Answer::Access(ResourceAccess::Granted {
        audience: audience.to_string(),
        root_domains: Vec::new(),
        grant,
    })
}

/// A form, the error it is answered and the case's name.
type Case<'a> = (Vec<(&'a str, &'a str)>, &'a str, &'a str);

/// A wired service asking `fake`, served, and a confidential client listing only the grant.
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
    let client_id = token_client(pool, &[CLIENT_CREDENTIALS], true).await;
    Setup {
        _ctx: ctx,
        svc,
        base,
        fake,
        client_id,
    }
}

impl Setup {
    /// POSTs `form` under the grant, the client authenticated by `client_secret_basic`.
    async fn post(&self, form: &[(&str, &str)]) -> reqwest::Response {
        let mut all = vec![("grant_type", CLIENT_CREDENTIALS)];
        all.extend_from_slice(form);
        post(&self.base, &all, Some((&self.client_id, SECRET))).await
    }

    fn principal(&self) -> Principal {
        Principal {
            kind: PrincipalKind::Client,
            id: self.client_id.clone(),
        }
    }

    fn nothing_asked(&self) -> bool {
        self.fake.asked().is_empty() && self.fake.asked_audience().is_empty()
    }
}

/// An `audience` that a Granted answer names mints a service token of the client itself: exactly
/// the claims `iss sub aud client_id is_service_account root_domains resources iat exp`, `sub` and
/// `client_id` the client, authz's audience, root domains and wildcard grant as answered, living the access TTL; no family,
/// no handle, no refresh or id token. authz is asked `audience_access` for the client principal.
#[tokio::test(flavor = "multi_thread")]
async fn a_granted_audience_mints_a_service_token_of_the_client() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let root_domains = vec!["lore.example".to_string(), "example.net".to_string()];
    let answer = ResourceAccess::Granted {
        audience: audience.clone(),
        root_domains: root_domains.clone(),
        grant: wildcard(),
    };
    let s = setup(&pool, Answer::Access(answer)).await;

    let resp = s.post(&[("audience", audience.as_str())]).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let body = json(resp).await;
    assert_eq!(body["token_type"], "Bearer");
    for absent in ["refresh_token", "id_token", "scope", "issued_token_type"] {
        assert!(body.get(absent).is_none(), "no {absent}: {body}");
    }
    let token = body["access_token"].as_str().unwrap();
    let header = jsonwebtoken::decode_header(token).unwrap();
    assert_eq!(header.typ.as_deref(), Some(ACCESS_TOKEN_TYP));
    let claims = unverified_claims(token);
    let mut names: Vec<&str> = claims.as_object().unwrap().keys().map(String::as_str).collect();
    names.sort_unstable();
    let want = [
        "aud",
        "client_id",
        "exp",
        "iat",
        "is_service_account",
        "iss",
        "resources",
        "root_domains",
        "sub",
    ];
    assert_eq!(names, want);
    assert_eq!(claims["iss"], s.svc.tokens.issuer());
    assert_eq!(claims["sub"], s.client_id.as_str());
    assert_eq!(claims["client_id"], s.client_id.as_str());
    assert_eq!(claims["aud"], audience.as_str());
    assert_eq!(claims["is_service_account"], true);
    assert_eq!(claims["root_domains"], serde_json::json!(root_domains));
    let resources = serde_json::json!([{ "resource_id": "urc-*", "permission": ["read", "write"] }]);
    assert_eq!(claims["resources"], resources);
    let lives = claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap();
    assert_eq!(lives, ACCESS_TTL_SECS, "a 15-minute token");
    assert_eq!(body["expires_in"].as_i64().unwrap(), lives);
    assert_eq!(s.fake.asked_audience(), [(s.principal(), audience.clone())]);
    assert!(s.fake.asked().is_empty(), "no resource_access: {:?}", s.fake.asked());
    assert!(
        s.svc.tokens.verify_access(token).await.unwrap().is_none(),
        "never a Swarog bearer"
    );

    delete_client(&pool, &s.client_id).await;
}

/// A `resource` mints the entry authz answers for that resource, as a token exchange does, and
/// authz is asked `resource_access` for the client principal.
#[tokio::test(flavor = "multi_thread")]
async fn a_granted_resource_mints_its_entry() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let entry = ResourceGrant {
        resource_id: "urc-0123abcd".to_string(),
        permission: vec!["read".to_string()],
    };
    let s = setup(&pool, granted(&audience, entry)).await;

    let resp = s.post(&[("resource", RESOURCE)]).await;
    assert_eq!(resp.status(), 200);
    let claims = unverified_claims(json(resp).await["access_token"].as_str().unwrap());
    assert_eq!(claims["aud"], audience.as_str());
    assert_eq!(
        claims["resources"],
        serde_json::json!([{ "resource_id": "urc-0123abcd", "permission": ["read"] }])
    );
    assert_eq!(claims["sub"], s.client_id.as_str());
    assert_eq!(s.fake.asked(), [(s.principal(), RESOURCE.to_string())]);
    assert!(
        s.fake.asked_audience().is_empty(),
        "no audience_access: {:?}",
        s.fake.asked_audience()
    );

    delete_client(&pool, &s.client_id).await;
}

/// Denied (no global role) is `access_denied`, NotAResource `invalid_target`, and every authz
/// error, or no authz query at all, `temporarily_unavailable`.
#[tokio::test(flavor = "multi_thread")]
async fn each_authz_answer_maps_to_its_token_error() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let s = setup(&pool, Answer::Access(ResourceAccess::Denied)).await;
    let form = [("audience", audience.as_str())];
    let cases: [(Answer, u16, &str, &str); 4] = [
        (
            Answer::Access(ResourceAccess::Denied),
            400,
            "access_denied",
            "no global role",
        ),
        (
            Answer::Access(ResourceAccess::NotAResource),
            400,
            "invalid_target",
            "no such server",
        ),
        (
            Answer::Fail(|| Error::unavailable("authz down")),
            503,
            "temporarily_unavailable",
            "unavailable",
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
        assert_error(s.post(&form).await, status, error, case).await;
        assert_eq!(s.fake.asked_audience().len(), n + 1, "{case}: authz asked once");
    }

    let (_ctx, no_authz) = wired(&pool).await;
    let base = serve_default(no_authz).await;
    let resp = post(
        &base,
        &[("grant_type", CLIENT_CREDENTIALS), form[0]],
        Some((&s.client_id, SECRET)),
    )
    .await;
    assert_error(resp, 503, "temporarily_unavailable", "no authz query").await;

    delete_client(&pool, &s.client_id).await;
}

/// A list-only answer for an `audience` (a client holding a role on some resource of the server
/// and no global role) mints a service token with authz's audience and root domains and no
/// resource (`resources: []`), which accounts' `TokenVerifier`, lorehub's check on a
/// `lore.user.v1` call, accepts as the client for that audience.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_only_audience_mints_a_token_with_no_resource() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let root_domains = vec!["lore.example".to_string()];
    let answer = ResourceAccess::Listing {
        audience: audience.clone(),
        root_domains: root_domains.clone(),
    };
    let s = setup(&pool, Answer::Access(answer)).await;

    let resp = s.post(&[("audience", audience.as_str())]).await;
    assert_eq!(resp.status(), 200);
    let token = json(resp).await["access_token"].as_str().unwrap().to_string();
    let claims = unverified_claims(&token);
    assert_eq!(claims["aud"], audience.as_str());
    assert_eq!(claims["sub"], s.client_id.as_str());
    assert_eq!(claims["is_service_account"], true);
    assert_eq!(claims["root_domains"], serde_json::json!(root_domains));
    assert_eq!(
        claims["resources"],
        serde_json::json!([]),
        "a list-only token carries no grant"
    );
    assert_eq!(s.fake.asked_audience(), [(s.principal(), audience.clone())]);
    let verified = s
        .svc
        .verify_access_token(token.clone(), vec![audience.clone()])
        .await
        .unwrap();

    delete_client(&pool, &s.client_id).await;
    assert_eq!(
        verified,
        Some(VerifiedSubject {
            kind: SubjectKind::Client,
            id: s.client_id.clone()
        })
    );
}

/// A list-only answer for a `resource`, which authz never gives, is `server_error`.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_only_resource_answer_is_a_server_error() {
    let Some(pool) = test_pool().await else { return };
    let answer = ResourceAccess::Listing {
        audience: resource_audience(),
        root_domains: Vec::new(),
    };
    let s = setup(&pool, Answer::Access(answer)).await;

    assert_error(
        s.post(&[("resource", RESOURCE)]).await,
        500,
        "server_error",
        "list-only resource",
    )
    .await;
    assert_eq!(s.fake.asked(), [(s.principal(), RESOURCE.to_string())]);

    delete_client(&pool, &s.client_id).await;
}

/// Sets the default audience of `client_id`, as the portal's Create client stores it.
async fn set_default_audience(pool: &PgPool, client_id: &str, audience: &str) {
    sqlx::query("UPDATE accounts.oidc_clients SET default_audience = $2 WHERE client_id = $1")
        .bind(client_id)
        .bind(audience)
        .execute(pool)
        .await
        .unwrap();
}

/// A request naming neither `resource` nor `audience` is `invalid_target` for a client with no
/// default audience; once the client has one, the same request mints for it as if it named it:
/// authz is asked `audience_access` for the default.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_naming_no_target_gets_the_default_audience() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let s = setup(&pool, granted(&audience, wildcard())).await;
    assert_error(s.post(&[]).await, 400, "invalid_target", "no target and no default").await;
    assert!(
        s.nothing_asked(),
        "authz asked: {:?} {:?}",
        s.fake.asked(),
        s.fake.asked_audience()
    );

    set_default_audience(&pool, &s.client_id, &audience).await;
    let resp = s.post(&[]).await;
    assert_eq!(resp.status(), 200);
    let claims = unverified_claims(json(resp).await["access_token"].as_str().unwrap());
    assert_eq!(claims["aud"], audience.as_str());
    assert_eq!(claims["sub"], s.client_id.as_str());
    assert_eq!(s.fake.asked_audience(), [(s.principal(), audience.clone())]);
    assert!(s.fake.asked().is_empty(), "no resource_access: {:?}", s.fake.asked());

    delete_client(&pool, &s.client_id).await;
}

/// A named target overrides the default audience: an `audience` is asked as named, a `resource`
/// as a resource, and a malformed `audience` is still `invalid_target`, never the default.
#[tokio::test(flavor = "multi_thread")]
async fn a_named_target_overrides_the_default_audience() {
    let Some(pool) = test_pool().await else { return };
    let (audience, default) = (resource_audience(), resource_audience());
    let s = setup(&pool, granted(&audience, wildcard())).await;
    set_default_audience(&pool, &s.client_id, &default).await;
    let padded = format!(" {audience}");

    assert_eq!(s.post(&[("audience", audience.as_str())]).await.status(), 200);
    assert_eq!(s.post(&[("resource", RESOURCE)]).await.status(), 200);
    assert_error(
        s.post(&[("audience", padded.as_str())]).await,
        400,
        "invalid_target",
        "a padded audience",
    )
    .await;
    assert_eq!(
        s.fake.asked_audience(),
        [(s.principal(), audience.clone())],
        "the named audience only"
    );
    assert_eq!(s.fake.asked(), [(s.principal(), RESOURCE.to_string())]);

    delete_client(&pool, &s.client_id).await;
}

/// A request of the wrong shape is refused before authz is asked: no target is `invalid_target`,
/// both `resource` and `audience` `invalid_request`, a `scope` `invalid_scope`. An `audience`
/// is taken exactly as sent: leading or trailing whitespace, a control character or one over
/// authz's audience cap is `invalid_target`, though a URL parse would match it to a server.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_request_is_refused_before_authz() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let s = setup(&pool, granted(&audience, wildcard())).await;
    let (padded, tabbed, belled) = (
        format!(" {audience}"),
        format!("\t{audience}\n"),
        format!("{audience}\u{7}"),
    );
    let trailing = format!("{audience} ");
    let long = format!("https://lore.example/{}", "a".repeat(MAX_RESOURCE_AUDIENCE_BYTES));
    let cases: [Case; 8] = [
        (vec![], "invalid_target", "no target"),
        (
            vec![("resource", RESOURCE), ("audience", audience.as_str())],
            "invalid_request",
            "both targets",
        ),
        (
            vec![("audience", audience.as_str()), ("scope", "read")],
            "invalid_scope",
            "a scope",
        ),
        (vec![("audience", padded.as_str())], "invalid_target", "a leading space"),
        (
            vec![("audience", trailing.as_str())],
            "invalid_target",
            "a trailing space",
        ),
        (
            vec![("audience", tabbed.as_str())],
            "invalid_target",
            "a tab and a newline around it",
        ),
        (
            vec![("audience", belled.as_str())],
            "invalid_target",
            "a control character",
        ),
        (
            vec![("audience", long.as_str())],
            "invalid_target",
            "over the audience cap",
        ),
    ];
    for (form, error, case) in cases {
        assert_error(s.post(&form).await, 400, error, case).await;
    }
    assert!(
        s.nothing_asked(),
        "authz asked: {:?} {:?}",
        s.fake.asked(),
        s.fake.asked_audience()
    );
    assert_eq!(
        s.post(&[("audience", audience.as_str())]).await.status(),
        200,
        "the exact spelling mints"
    );

    delete_client(&pool, &s.client_id).await;
}

/// Only a confidential client listing the grant gets a token: a public client listing it (a row
/// the portal refuses) and a confidential client not listing it are `unauthorized_client`, a
/// wrong secret `invalid_client`, all before authz is asked.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_confidential_client_listing_the_grant_gets_a_token() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let s = setup(&pool, granted(&audience, wildcard())).await;
    let public = token_client(&pool, &[CLIENT_CREDENTIALS], false).await;
    let public_form = [
        ("grant_type", CLIENT_CREDENTIALS),
        ("client_id", public.as_str()),
        ("audience", audience.as_str()),
    ];
    assert_error(
        post(&s.base, &public_form, None).await,
        400,
        "unauthorized_client",
        "a public client",
    )
    .await;
    let unlisted = token_client(&pool, &[AUTHORIZATION_CODE], true).await;
    let unlisted_form = [("grant_type", CLIENT_CREDENTIALS), ("audience", audience.as_str())];
    let resp = post(&s.base, &unlisted_form, Some((&unlisted, SECRET))).await;
    assert_error(resp, 400, "unauthorized_client", "a confidential client not listing it").await;
    let resp = post(&s.base, &unlisted_form, Some((&s.client_id, "cs_wrong"))).await;
    assert_error(resp, 401, "invalid_client", "a wrong secret").await;
    assert!(
        s.nothing_asked(),
        "authz asked: {:?} {:?}",
        s.fake.asked(),
        s.fake.asked_audience()
    );

    for client_id in [public, unlisted, s.client_id.clone()] {
        delete_client(&pool, &client_id).await;
    }
}

/// The audience guard both mints share: an answer of the Swarog audience, of a client's audience
/// or of an audience that is not a web audience is refused (`temporarily_unavailable`) and mints
/// nothing, so no service token passes the gateway's or a relying party's audience check.
#[tokio::test(flavor = "multi_thread")]
async fn an_audience_a_token_must_not_carry_is_never_minted() {
    let Some(pool) = test_pool().await else { return };
    let s = setup(&pool, granted(SWAROG_AUDIENCE, wildcard())).await;
    let audience = resource_audience();
    let form = [("audience", audience.as_str())];
    assert_error(
        s.post(&form).await,
        503,
        "temporarily_unavailable",
        "the Swarog audience",
    )
    .await;

    let relying_party = insert_client_for(&pool, &[AUTHORIZATION_CODE], &audience, &[]).await;
    s.fake.answer(granted(&audience, wildcard()));
    assert_error(
        s.post(&form).await,
        503,
        "temporarily_unavailable",
        "a client's audience",
    )
    .await;
    delete_client(&pool, &relying_party).await;

    s.fake.answer(granted(&format!("lore-{}", suffix()), wildcard()));
    assert_error(
        s.post(&form).await,
        503,
        "temporarily_unavailable",
        "not a web audience",
    )
    .await;

    s.fake.answer(granted(&audience, wildcard()));
    assert_eq!(
        s.post(&form).await.status(),
        200,
        "the same audience once no client carries it"
    );

    delete_client(&pool, &s.client_id).await;
}

/// authz is asked with no accounts row locked (the client row is free FOR UPDATE NOWAIT while it
/// answers), and the mint re-checks the client in its own transaction: a client deleted through
/// the service while authz answers gets no token.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_deleted_while_authz_answers_gets_no_token() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let s = setup(&pool, granted(&audience, wildcard())).await;
    let probes: Arc<Mutex<Vec<String>>> = Arc::default();
    let (probe_pool, seen, svc, client_id) = (pool.clone(), probes.clone(), s.svc.clone(), s.client_id.clone());
    s.fake.during(Arc::new(move || {
        let (pool, seen, svc, client_id) = (probe_pool.clone(), seen.clone(), svc.clone(), client_id.clone());
        Box::pin(async move {
            let mut tx = pool.begin().await.unwrap();
            let taken = sqlx::query("SELECT 1 FROM accounts.oidc_clients WHERE client_id = $1 FOR UPDATE NOWAIT")
                .bind(&client_id)
                .execute(&mut *tx)
                .await;
            seen.lock()
                .unwrap()
                .push(taken.map_or_else(|e| e.to_string(), |_| "free".to_string()));
            tx.rollback().await.unwrap();
            if seen.lock().unwrap().last().is_some_and(|p| p == "free") {
                assert!(svc.delete_client(&client_id).await.unwrap(), "the client is deleted");
            }
        })
    }));

    let resp = s.post(&[("audience", audience.as_str())]).await;
    assert_eq!(
        *probes.lock().unwrap(),
        ["free"],
        "the client row is free while authz answers"
    );
    assert_error(
        resp,
        400,
        "unauthorized_client",
        "the client deleted while authz answered",
    )
    .await;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(&s.client_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "the delete committed");
}
