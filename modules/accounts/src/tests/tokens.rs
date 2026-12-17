//! Access tokens: the signer, `verify_access`, the boot size check, the
//! `token_revocations` writers and the `TokenState` snapshot.

use super::*;
use crate::jwt::{longest_answer, IdClaimsParams, ResourceAnswer, Tokens};
use crate::store::MintedAccess;
use accountsapi::TokenState as _;

/// What a mint for a Swarog-audience client `client_id` stamps at `iat`.
fn swarog_mint(client_id: &str, iat: i64) -> MintedAccess {
    MintedAccess {
        client_id: client_id.to_string(),
        iat,
        audience: accountsapi::SWAROG_AUDIENCE.to_string(),
        root_domains: Vec::new(),
        handle: "Tester#0001".to_string(),
    }
}

async fn random_uuid(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// How many `token_revocations` rows name `id` in `column` (`family_id`, `user_id` or
/// `client_id`).
async fn revocations(pool: &PgPool, column: &str, id: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*)::int8 FROM accounts.token_revocations WHERE {column}::text = $1"
    )))
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn user_count(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*)::int8 FROM accounts.users WHERE id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Registers a password user for `tag` and answers its id and refresh token.
async fn registered(svc: &Service, tag: &str) -> (String, String) {
    let sess = svc
        .register(
            format!("{tag}-{}@test.local", suffix()),
            "pw".into(),
            tag.into(),
            test_client(),
        )
        .await
        .unwrap();
    (sess.user_id, sess.refresh_token)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_token_round_trips_and_one_past_exp_and_leeway_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let tokens = &svc.tokens;
    let (sub, sid) = (random_uuid(&pool).await, random_uuid(&pool).await);
    let now = Tokens::unix_now();
    let mut conn = pool.acquire().await.unwrap();

    let fresh = tokens.claims(&sub, &sid, &swarog_mint(TEST_CLIENT_ID, now));
    let token = tokens.sign(&mut conn, &fresh).await.unwrap();
    assert_eq!(tokens.verify_access(&token).await.unwrap(), Some(fresh.clone()));

    let stale = tokens.claims(&sub, &sid, &swarog_mint(TEST_CLIENT_ID, now - 3600));
    let expired = tokens.sign(&mut conn, &stale).await.unwrap();
    assert_eq!(
        tokens.verify_access(&expired).await.unwrap(),
        None,
        "a token an hour old verified"
    );

    let snapshot = tokens.snapshot().await.unwrap();
    let leeway = accountsapi::ACCESS_EXP_LEEWAY.as_secs() as i64;
    assert_eq!(
        Tokens::verify_against(&snapshot, &token, fresh.exp + leeway),
        Some(fresh.clone())
    );
    assert_eq!(Tokens::verify_against(&snapshot, &token, fresh.exp + leeway + 1), None);

    let mut tampered = token.clone();
    let last = if tampered.ends_with('A') { "B" } else { "A" };
    tampered.replace_range(tampered.len() - 1.., last);
    assert_eq!(
        Tokens::verify_against(&snapshot, &tampered, now),
        None,
        "a bad signature verified"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_swarog_clients_token_gains_only_the_users_handle() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let sess = svc
        .register(
            format!("swarog-{}@test.local", suffix()),
            "pw".into(),
            "Swarog".into(),
            test_client(),
        )
        .await
        .unwrap();
    let handle = handle_of(&svc, &sess.user_id).await;
    let verified = svc.tokens.verify_access(&sess.token).await.unwrap();
    cleanup_user(&pool, &sess.user_id).await;

    let claims = unverified_claims(&sess.token);
    let mut names: Vec<&str> = claims.as_object().unwrap().keys().map(String::as_str).collect();
    names.sort_unstable();
    let want = [
        "aud",
        "client_id",
        "exp",
        "iat",
        "iss",
        "jti",
        "preferred_username",
        "sid",
        "sub",
    ];
    assert_eq!(names, want);
    assert_eq!(claims["aud"], accountsapi::SWAROG_AUDIENCE);
    assert_eq!(claims["preferred_username"], handle.as_str());
    assert_eq!(verified.map(|c| c.preferred_username), Some(handle));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_boot_size_check_passes_the_default_issuer_and_refuses_a_long_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    svc.tokens.check_token_size(&mut conn).await.unwrap();

    let long = Tokens::new(
        pool.clone(),
        "accounts",
        format!("https://{}.example/accounts/oidc", "a".repeat(3000)),
        Arc::new(OnceLock::from(dev_kek())),
    );
    let err = long.check_token_size(&mut conn).await.unwrap_err().to_string();
    assert!(err.contains("ACCOUNTS_OIDC_ISSUER"), "{err}");
}

/// The boot size check measures every stored client: one whose audience makes its tokens too
/// long fails it, naming the client. The client is inserted in a rolled-back transaction, so no
/// other test's boot sees it.
#[tokio::test(flavor = "multi_thread")]
async fn the_boot_size_check_refuses_an_oversized_stored_client() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    svc.tokens.check_token_size(&mut tx).await.unwrap();

    let client_id = format!("t-oversized-{}", suffix());
    sqlx::query(
        "INSERT INTO accounts.oidc_clients (client_id, display_name, grant_types, audience) \
         VALUES ($1, 'oversized', $2, $3)",
    )
    .bind(&client_id)
    .bind(&accountsapi::grant_types::ALL[..])
    .bind("a".repeat(accountsapi::MAX_ACCESS_TOKEN_BYTES))
    .execute(&mut *tx)
    .await
    .unwrap();
    let err = svc.tokens.check_token_size(&mut tx).await.unwrap_err().to_string();
    tx.rollback().await.unwrap();
    assert!(err.contains(&format!("client {client_id}")), "{err}");
}

/// An answer of `grant` for `audience`, with no root domains.
fn answer(audience: &str, grant: authzapi::ResourceGrant) -> ResourceAnswer {
    ResourceAnswer {
        audience: audience.to_string(),
        root_domains: Vec::new(),
        grant: Some(grant),
    }
}

/// As many root domains as a resource server declares, as long together as it allows, built here
/// and not by the worst case under test.
fn most_domains() -> Vec<String> {
    let each = authzapi::MAX_RESOURCE_ROOT_DOMAINS_BYTES / authzapi::MAX_RESOURCE_ROOT_DOMAINS;
    (0..authzapi::MAX_RESOURCE_ROOT_DOMAINS)
        .map(|i| format!("lore{i}.{}", "a".repeat(each - 6)))
        .collect()
}

/// An answer of exactly `bytes` JSON bytes for `audience`, with [`most_domains`].
fn answer_with_most_domains(audience: &str, bytes: usize) -> ResourceAnswer {
    let mut answer = answer(audience, crate::jwt::grant_of_bytes(0));
    answer.root_domains = most_domains();
    let taken = crate::jwt::answer_json_bytes(&answer) - serde_json::to_vec(&answer.grant).unwrap().len();
    answer.grant = Some(crate::jwt::grant_of_bytes(bytes - taken));
    assert_eq!(crate::jwt::answer_json_bytes(&answer), bytes);
    answer
}

/// The root domains the worst case models, and those the tests mint with, are ones a resource
/// server may declare, as many and as long as `authzapi` allows.
#[test]
fn the_worst_case_root_domains_are_the_most_a_resource_server_declares() {
    for domains in [longest_answer(0).root_domains, most_domains()] {
        assert_eq!(domains.len(), authzapi::MAX_RESOURCE_ROOT_DOMAINS);
        assert_eq!(
            domains.iter().map(String::len).sum::<usize>(),
            authzapi::MAX_RESOURCE_ROOT_DOMAINS_BYTES
        );
        declarable(domains);
    }
}

fn declarable(domains: Vec<String>) {
    let server = authzapi::ResourceServer {
        audience: "https://lore.example.com".into(),
        resource_template: "https://lore.example.com/repo/{id}".into(),
        resource_id_template: "urc-{id}".into(),
        resource_wildcard: "urc-*".into(),
        required_action: "read".into(),
        actions: vec!["read".into()],
        root_domains: domains,
    };
    server.validate().expect("the worst case's root domains are declarable");
}

/// The longest token a token exchange mints within authz's answer bound,
/// `MAX_RESOURCE_ANSWER_JSON_BYTES`, root domains and their claim key included, is 3961 bytes under
/// a 128-byte issuer, inside `MAX_ACCESS_TOKEN_BYTES`, which holds answers up to 1652 JSON bytes. A
/// mint for the longest subject of an answer at the bound with the most root domains signs exactly
/// as long: the boot size check models the domains as the token writes them.
#[tokio::test(flavor = "multi_thread")]
async fn the_resource_token_worst_case_fits_the_token_cap() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, _svc) = wired(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let prefix = "https://";
    let issuer = format!("{prefix}{}", "a".repeat(128 - prefix.len()));
    assert_eq!(issuer.len(), 128);
    let tokens = Tokens::new(pool.clone(), "accounts", issuer, Arc::new(OnceLock::from(dev_kek())));
    let longest = |bytes: usize| {
        let claims = tokens.longest_resource_claims(bytes);
        let modeled = ResourceAnswer {
            audience: claims.aud.clone(),
            root_domains: claims.root_domains.clone(),
            grant: Some(claims.resources[0].clone()),
        };
        assert_eq!(
            crate::jwt::answer_json_bytes(&modeled),
            bytes,
            "an answer of {bytes} bytes"
        );
        claims
    };
    let bound = authzapi::MAX_RESOURCE_ANSWER_JSON_BYTES;
    let worst = longest(bound);
    let largest = longest(1652);
    let over = longest(1653);
    let worst_len = tokens.sign(&mut conn, &worst).await.unwrap().len();
    assert_eq!(worst_len, 3961);
    assert!(tokens.sign(&mut conn, &largest).await.unwrap().len() <= accountsapi::MAX_ACCESS_TOKEN_BYTES);
    assert!(tokens.sign(&mut conn, &over).await.unwrap().len() > accountsapi::MAX_ACCESS_TOKEN_BYTES);

    let subject = tokens.longest_claims("", &[]);
    let at_bound = answer_with_most_domains("https://lore.example/api", bound);
    let now = i64::MAX - crate::jwt::ACCESS_TTL_SECS;
    let (token, claims) = tokens
        .mint_resource(&mut conn, &subject, at_bound.clone(), now)
        .await
        .unwrap();
    assert_eq!(claims.root_domains, at_bound.root_domains);
    assert_eq!(
        token.len(),
        worst_len,
        "a mint at the bound signs as long as the worst case"
    );
}

/// The longest service token within authz's answer bound, which the boot size check signs, is an
/// answer of exactly that bound, fits `MAX_ACCESS_TOKEN_BYTES` under a 128-byte issuer, and signs
/// no shorter than a service token minted at the bound for the longest client id; the mint refuses
/// an answer past the bound.
#[tokio::test(flavor = "multi_thread")]
async fn the_service_token_worst_case_bounds_every_service_mint() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, _svc) = wired(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let prefix = "https://";
    let issuer = format!("{prefix}{}", "a".repeat(128 - prefix.len()));
    let tokens = Tokens::new(pool.clone(), "accounts", issuer, Arc::new(OnceLock::from(dev_kek())));
    let bound = authzapi::MAX_RESOURCE_ANSWER_JSON_BYTES;
    let worst = tokens.longest_service_claims(bound);
    let modeled = ResourceAnswer {
        audience: worst.aud.clone(),
        root_domains: worst.root_domains.clone(),
        grant: Some(worst.resources[0].clone()),
    };
    assert_eq!(crate::jwt::answer_json_bytes(&modeled), bound, "an answer of the bound");
    let typ = accountsapi::ACCESS_TOKEN_TYP;
    let worst_len = tokens.sign_typed(&mut conn, typ, &worst).await.unwrap().len();
    assert!(worst_len <= accountsapi::MAX_ACCESS_TOKEN_BYTES, "{worst_len}");

    let audience = "https://lore.example/api";
    let client_id = "x".repeat(accountsapi::MAX_CLIENT_ID_BYTES);
    let now = i64::MAX - crate::jwt::ACCESS_TTL_SECS;
    let at_bound = answer_with_most_domains(audience, bound);
    let (token, claims) = tokens
        .mint_service(&mut conn, &client_id, at_bound.clone(), now)
        .await
        .unwrap();
    assert_eq!(claims.root_domains, at_bound.root_domains);
    assert_eq!(
        token.len(),
        worst_len,
        "a mint at the bound signs as long as the worst case"
    );
    let rest = bound - serde_json::to_vec(audience).unwrap().len() - "[]".len();
    let bare = answer(audience, crate::jwt::grant_of_bytes(rest));
    let (token, _) = tokens.mint_service(&mut conn, &client_id, bare, now).await.unwrap();
    assert!(
        token.len() <= worst_len,
        "a mint of {} bytes past the worst case's {worst_len}",
        token.len()
    );

    let mut over = at_bound;
    over.grant = Some(crate::jwt::grant_of_bytes(
        serde_json::to_vec(&over.grant).unwrap().len() + 1,
    ));
    let err = tokens.mint_service(&mut conn, &client_id, over, now).await.unwrap_err();
    assert!(
        err.to_string().contains("resource audience, root domains and grant"),
        "{err}"
    );
}

/// Both mints copy the answer's root domains into the token's `root_domains` claim, and write no
/// such claim for an answer without any.
#[tokio::test(flavor = "multi_thread")]
async fn both_mints_copy_the_answers_root_domains() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let tokens = &svc.tokens;
    let (sub, sid) = (random_uuid(&pool).await, random_uuid(&pool).await);
    let now = Tokens::unix_now();
    let mut conn = pool.acquire().await.unwrap();
    let subject = resource_subject(tokens, &sub, &sid, now);
    let domains = vec!["lore.example".to_string(), "example.net".to_string()];
    let mut with = answer("https://lore.example/api", lore_grant());
    with.root_domains = domains.clone();

    let (token, claims) = tokens
        .mint_resource(&mut conn, &subject, with.clone(), now)
        .await
        .unwrap();
    assert_eq!(claims.root_domains, domains);
    assert_eq!(
        unverified_claims(&token)["root_domains"],
        serde_json::json!(domains),
        "exchange"
    );
    let (token, claims) = tokens
        .mint_service(&mut conn, TEST_CLIENT_ID, with.clone(), now)
        .await
        .unwrap();
    assert_eq!(claims.root_domains, domains);
    assert_eq!(
        unverified_claims(&token)["root_domains"],
        serde_json::json!(domains),
        "service"
    );

    let without = answer(&with.audience, lore_grant());
    let (token, _) = tokens
        .mint_resource(&mut conn, &subject, without.clone(), now)
        .await
        .unwrap();
    assert!(
        unverified_claims(&token).get("root_domains").is_none(),
        "exchange, none answered"
    );
    let (token, _) = tokens
        .mint_service(&mut conn, TEST_CLIENT_ID, without, now)
        .await
        .unwrap();
    assert!(
        unverified_claims(&token).get("root_domains").is_none(),
        "service, none answered"
    );
}

/// The boot size check measures a token exchange's longest token from authz's answer bound: an
/// issuer whose Swarog tokens fit but whose resource tokens can be over the cap fails it.
#[tokio::test(flavor = "multi_thread")]
async fn the_boot_size_check_refuses_an_issuer_too_long_for_a_resource_token() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, _svc) = wired(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let long = Tokens::new(
        pool.clone(),
        "accounts",
        format!("https://{}.example/accounts/oidc", "a".repeat(700)),
        Arc::new(OnceLock::from(dev_kek())),
    );
    let swarog = long
        .longest_token_bytes(&mut conn, accountsapi::SWAROG_AUDIENCE, &[])
        .await
        .unwrap();
    assert!(
        swarog <= accountsapi::MAX_ACCESS_TOKEN_BYTES,
        "the Swarog case alone fails at {swarog} bytes"
    );

    let err = long.check_token_size(&mut conn).await.unwrap_err().to_string();
    assert!(err.contains("a token exchange's token"), "{err}");
    assert!(err.contains("ACCOUNTS_OIDC_ISSUER"), "{err}");
}

/// A subject access token of a Swarog client with root domains, minted at `iat`.
fn resource_subject(tokens: &Tokens, sub: &str, sid: &str, iat: i64) -> crate::jwt::AccessClaims {
    let mut minted = swarog_mint(TEST_CLIENT_ID, iat);
    minted.root_domains = vec!["play.example".to_string()];
    tokens.claims(sub, sid, &minted)
}

fn lore_grant() -> authzapi::ResourceGrant {
    authzapi::ResourceGrant {
        resource_id: "urc-0123abcd".to_string(),
        permission: vec!["read".to_string(), "write".to_string()],
    }
}

/// A minted resource token carries the subject's user, client, family and handle, `aud` the
/// answer's audience and its one grant, no root domains for an answer without any (not the
/// subject's), and an `exp` never past the subject's; the Swarog verifiers refuse it by audience.
#[tokio::test(flavor = "multi_thread")]
async fn a_minted_resource_token_carries_one_grant_and_never_outlives_its_subject() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let tokens = &svc.tokens;
    let (sub, sid) = (random_uuid(&pool).await, random_uuid(&pool).await);
    let now = Tokens::unix_now();
    let audience = "https://lore.example/api";
    let mut conn = pool.acquire().await.unwrap();

    let subject = resource_subject(tokens, &sub, &sid, now - 60);
    let (token, claims) = tokens
        .mint_resource(&mut conn, &subject, answer(audience, lore_grant()), now)
        .await
        .unwrap();
    assert_eq!(claims.exp, subject.exp, "the minted token outlives its subject");
    assert_eq!(
        tokens.verify_signed(&token, audience).await.unwrap(),
        Some(claims.clone())
    );
    assert_eq!(
        (
            claims.iss.as_str(),
            claims.sub.as_str(),
            claims.aud.as_str(),
            claims.client_id.as_str()
        ),
        (tokens.issuer(), sub.as_str(), audience, TEST_CLIENT_ID)
    );
    assert_eq!((claims.sid.as_str(), claims.iat), (sid.as_str(), now));
    assert_eq!(claims.preferred_username, subject.preferred_username);
    assert_ne!(claims.jti, subject.jti);
    assert_eq!(claims.resources, vec![lore_grant()]);

    let json = unverified_claims(&token);
    let mut names: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
    names.sort_unstable();
    let want = [
        "aud",
        "client_id",
        "exp",
        "iat",
        "iss",
        "jti",
        "preferred_username",
        "resources",
        "sid",
        "sub",
    ];
    assert_eq!(names, want, "a minted token carries root domains or misses a claim");
    let resources = serde_json::json!([{"resource_id": "urc-0123abcd", "permission": ["read", "write"]}]);
    assert_eq!(json["resources"], resources);

    let snapshot = tokens.snapshot().await.unwrap();
    assert_eq!(
        tokens.verify_access(&token).await.unwrap(),
        None,
        "verify_access took a resource token"
    );
    assert_eq!(
        Tokens::verify_against(&snapshot, &token, now),
        None,
        "verify_against took a resource token"
    );

    let mut lasting = subject.clone();
    lasting.exp = now + 10 * crate::jwt::ACCESS_TTL_SECS;
    let (_, capped) = tokens
        .mint_resource(&mut conn, &lasting, answer(audience, lore_grant()), now)
        .await
        .unwrap();
    assert_eq!(
        capped.exp,
        now + crate::jwt::ACCESS_TTL_SECS,
        "the minted token outlives the access TTL"
    );
}

/// The mint refuses an answer whose audience, root domains and grant JSON forms are over authz's
/// answer bound together, escapes counted, which only an authz of another build sends, and a
/// signed token over the cap; an answer at the bound mints under the test issuer.
#[tokio::test(flavor = "multi_thread")]
async fn a_mint_past_a_bound_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let tokens = &svc.tokens;
    let (sub, sid) = (random_uuid(&pool).await, random_uuid(&pool).await);
    let now = Tokens::unix_now();
    let mut conn = pool.acquire().await.unwrap();
    let subject = resource_subject(tokens, &sub, &sid, now);
    let audience = "https://lore.example/api";
    let bound = authzapi::MAX_RESOURCE_ANSWER_JSON_BYTES;
    let at_cap = || answer_with_most_domains(audience, bound);

    tokens.mint_resource(&mut conn, &subject, at_cap(), now).await.unwrap();

    let refused = "resource audience, root domains and grant";
    let mut over_grant = at_cap();
    over_grant.grant = Some(crate::jwt::grant_of_bytes(
        serde_json::to_vec(&over_grant.grant).unwrap().len() + 1,
    ));
    let err = tokens
        .mint_resource(&mut conn, &subject, over_grant, now)
        .await
        .unwrap_err();
    assert!(err.to_string().contains(refused), "{err}");

    // One root domain byte more than the cap's: the bound counts the domains.
    let mut over_domains = at_cap();
    over_domains.root_domains[0].push('a');
    let err = tokens
        .mint_resource(&mut conn, &subject, over_domains, now)
        .await
        .unwrap_err();
    assert!(err.to_string().contains(refused), "{err}");

    // As many raw bytes as `audience`, one more in JSON: the bound counts the escape.
    let quoted = "https://lore.example/a\"i";
    assert_eq!(quoted.len(), audience.len());
    let mut over_escape = at_cap();
    over_escape.audience = quoted.to_string();
    let err = tokens
        .mint_resource(&mut conn, &subject, over_escape, now)
        .await
        .unwrap_err();
    assert!(err.to_string().contains(refused), "{err}");

    let long = Tokens::new(
        pool.clone(),
        "accounts",
        format!("https://{}.example/accounts/oidc", "a".repeat(2500)),
        Arc::new(OnceLock::from(dev_kek())),
    );
    let err = long
        .mint_resource(&mut conn, &subject, at_cap(), now)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("signed resource token"), "{err}");
}

/// An id_token is signed by the active key as `typ` JWT with the D7 claims, `aud` the client's
/// id, and neither access verifier takes it for an access token.
#[tokio::test(flavor = "multi_thread")]
async fn an_id_token_is_typ_jwt_and_refused_by_the_access_verifiers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let tokens = &svc.tokens;
    let sub = random_uuid(&pool).await;
    let now = Tokens::unix_now();
    let mut conn = pool.acquire().await.unwrap();

    let sid = random_uuid(&pool).await;
    let claims = tokens.id_claims(IdClaimsParams {
        sub: &sub,
        client_id: TEST_CLIENT_ID,
        iat: now,
        auth_time: now - 30,
        nonce: Some("n-0S6_WzA2Mj"),
        sid: Some(&sid),
        handle: "Tester#0001",
    });
    let without_nonce = tokens.id_claims(IdClaimsParams {
        sub: &sub,
        client_id: TEST_CLIENT_ID,
        iat: now,
        auth_time: now - 30,
        nonce: None,
        sid: None,
        handle: "Tester#0001",
    });
    let token = tokens.sign_id(&mut conn, &claims).await.unwrap();
    let bare = tokens.sign_id(&mut conn, &without_nonce).await.unwrap();

    let header = jsonwebtoken::decode_header(&token).unwrap();
    assert_eq!(header.typ.as_deref(), Some(crate::jwt::ID_TOKEN_TYP));
    assert_eq!(header.alg, jsonwebtoken::Algorithm::ES256);
    let snapshot = tokens.snapshot().await.unwrap();
    let jwk = snapshot
        .keys
        .iter()
        .find(|k| Some(&k.kid) == header.kid.as_ref())
        .expect("signed by a live key");
    let key = jsonwebtoken::DecodingKey::from_ec_components(&jwk.x, &jwk.y).unwrap();
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::ES256);
    validation.set_issuer(&[&snapshot.issuer]);
    validation.set_audience(&[TEST_CLIENT_ID]);
    let decoded = jsonwebtoken::decode::<crate::jwt::IdClaims>(&token, &key, &validation)
        .unwrap()
        .claims;
    assert_eq!(decoded, claims);
    assert_eq!(decoded.exp, now + crate::jwt::ACCESS_TTL_SECS);

    let mut names: Vec<String> = unverified_claims(&bare).as_object().unwrap().keys().cloned().collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["aud", "auth_time", "exp", "iat", "iss", "preferred_username", "sub"]
    );

    for id_token in [&token, &bare] {
        assert_eq!(
            tokens.verify_access(id_token).await.unwrap(),
            None,
            "verify_access took an id_token"
        );
        assert_eq!(
            Tokens::verify_against(&snapshot, id_token, now),
            None,
            "verify_against took an id_token"
        );
    }
}

/// Valid access claims signed as typ [`crate::jwt::ID_TOKEN_TYP`] are refused by both access
/// verifiers, which accept the same claims signed as an access token: the typ check alone
/// keeps an id_token from passing as an access token.
#[tokio::test(flavor = "multi_thread")]
async fn access_claims_signed_as_an_id_token_are_refused_on_typ_alone() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let tokens = &svc.tokens;
    let (sub, sid) = (random_uuid(&pool).await, random_uuid(&pool).await);
    let now = Tokens::unix_now();
    let mut conn = pool.acquire().await.unwrap();

    let claims = tokens.claims(&sub, &sid, &swarog_mint(TEST_CLIENT_ID, now));
    let access = tokens.sign(&mut conn, &claims).await.unwrap();
    let id_typed = tokens
        .sign_typed(&mut conn, crate::jwt::ID_TOKEN_TYP, &claims)
        .await
        .unwrap();
    let snapshot = tokens.snapshot().await.unwrap();
    assert_eq!(tokens.verify_access(&access).await.unwrap(), Some(claims.clone()));
    assert_eq!(Tokens::verify_against(&snapshot, &access, now), Some(claims.clone()));
    assert_eq!(
        tokens.verify_access(&id_typed).await.unwrap(),
        None,
        "verify_access took typ JWT"
    );
    assert_eq!(
        Tokens::verify_against(&snapshot, &id_typed, now),
        None,
        "verify_against took typ JWT"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_replayed_outside_grace_writes_one_family_revocation() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (pid, refresh) = registered(&svc, "RevFamily").await;
    let family: String = sqlx::query_scalar("SELECT family_id::text FROM accounts.refresh_tokens WHERE token = $1")
        .bind(&refresh)
        .fetch_one(&pool)
        .await
        .unwrap();

    svc.refresh(refresh.clone()).await.unwrap();
    sqlx::query("UPDATE accounts.refresh_tokens SET used_at = now() + make_interval(secs => $2) WHERE token = $1")
        .bind(&refresh)
        .bind(-60.0_f64)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(revocations(&pool, "family_id", &family).await, 0);

    let err = svc.refresh(refresh).await.unwrap_err();
    assert_eq!(err.status, opsapi::Status::Unauthorized);
    assert_eq!(
        revocations(&pool, "family_id", &family).await,
        1,
        "the replay must revoke its family once"
    );
    assert_eq!(
        revocations(&pool, "user_id", &pid).await,
        0,
        "a replay revokes the family, not the user"
    );

    cleanup_user(&pool, &pid).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_password_writes_one_user_revocation_that_outlives_the_user() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (pid, _) = registered(&svc, "RevReset").await;

    let reset = svc.reset_password(&pid).await.unwrap();
    assert!(
        matches!(reset, PasswordReset::Reset { .. }),
        "the user has a password to reset"
    );
    assert_eq!(revocations(&pool, "user_id", &pid).await, 1);

    cleanup_user(&pool, &pid).await;
    assert_eq!(user_count(&pool, &pid).await, 0);
    assert_eq!(
        revocations(&pool, "user_id", &pid).await,
        1,
        "the user's cascade took its revocation"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_account_writes_one_user_revocation_that_outlives_the_user() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (pid, _) = registered(&svc, "RevDelete").await;

    let ticket = svc.begin_delete(Identity::user(&pid)).await.unwrap().ticket;
    svc.delete_account(Identity::user(&pid), ticket).await.unwrap();
    assert_eq!(user_count(&pool, &pid).await, 0, "delete_account must delete the user");
    assert_eq!(
        revocations(&pool, "user_id", &pid).await,
        1,
        "the delete must leave one user revocation"
    );

    cleanup_user(&pool, &pid).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoke_all_writes_one_user_revocation_that_outlives_the_user() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (pid, _) = registered(&svc, "RevAll").await;
    let mut second = svc.store.pool.begin().await.unwrap();
    svc.store
        .insert_family_tx(
            &mut second,
            &pid,
            TEST_CLIENT_ID,
            None,
            store::SessionMeta::kind("other"),
        )
        .await
        .unwrap();
    second.commit().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let revoked = svc.store.revoke_user_families_tx(&mut tx, &pid).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(revoked, Some(2), "both families are revoked");
    assert_eq!(
        revocations(&pool, "user_id", &pid).await,
        1,
        "two families must still be one user row"
    );

    cleanup_user(&pool, &pid).await;
    assert_eq!(user_count(&pool, &pid).await, 0);
    assert_eq!(
        revocations(&pool, "user_id", &pid).await,
        1,
        "the user's cascade took its revocation"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_delete_writes_one_client_revocation() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let client = insert_client(&pool, &accountsapi::grant_types::ALL[..]).await;

    assert!(svc.delete_client(&client).await.unwrap());
    let left: i64 = sqlx::query_scalar("SELECT count(*)::int8 FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(&client)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert_eq!(revocations(&pool, "client_id", &client).await, 1);
    let _ = asyncevents::testing::cleanup_events(&pool, "client_id", &client).await;
}

/// The rows of `table` (`accounts.oidc_clients` or `accounts.token_families`) naming the client.
async fn client_rows(pool: &PgPool, table: &str, client_id: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*)::int8 FROM {table} WHERE client_id = $1"
    )))
    .bind(client_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn client_deleted_events(pool: &PgPool, client_id: &str) -> i64 {
    asyncevents::testing::events_count(pool, "client.deleted", "client_id", client_id)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_delete_appends_one_client_deleted() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let client = insert_client(&pool, &accountsapi::grant_types::ALL[..]).await;

    let deleted = svc.delete_client(&client).await.unwrap();
    let appended = client_deleted_events(&pool, &client).await;
    let _ = asyncevents::testing::cleanup_events(&pool, "client_id", &client).await;

    assert!(deleted);
    assert_eq!(
        appended, 1,
        "a client delete must append exactly one client.deleted naming the client"
    );
}

/// The append shares the delete's transaction ([`wired_with_failing_bus`] fails exactly at
/// `emit_tx`): the delete rolls back whole and nothing is appended.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_delete_whose_append_fails_leaves_the_client_its_families_and_no_revocation() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let client = insert_client(&pool, &accountsapi::grant_types::ALL[..]).await;
    let email = format!("delfail-{}@test.local", suffix());
    let pid = svc
        .register(email, "pw".into(), "DelFail".into(), client.clone())
        .await
        .unwrap()
        .user_id;
    let families_before = client_rows(&pool, "accounts.token_families", &client).await;

    let failing_svc = wired_with_failing_bus(&pool).await;
    let refused = failing_svc.delete_client(&client).await;
    let clients_left = client_rows(&pool, "accounts.oidc_clients", &client).await;
    let families_after = client_rows(&pool, "accounts.token_families", &client).await;
    let revoked = revocations(&pool, "client_id", &client).await;
    let appended = client_deleted_events(&pool, &client).await;
    cleanup_user(&pool, &pid).await;
    delete_client(&pool, &client).await;

    assert_eq!(refused.unwrap_err().status, opsapi::Status::Internal);
    assert_eq!(clients_left, 1, "the client row must survive the rollback");
    assert_eq!(
        families_before, 1,
        "the registration must have opened a family under the client"
    );
    assert_eq!(
        families_after, families_before,
        "the client's families must survive the rollback"
    );
    assert_eq!(revoked, 0, "no client revocation may survive the rollback");
    assert_eq!(appended, 0, "a rolled-back delete must append nothing");
}

/// An unknown client is `Ok(false)` even on a bus whose append fails, so its delete never appends.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_an_unknown_client_appends_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let unknown = format!("t-{}", suffix());
    let failing_svc = wired_with_failing_bus(&pool).await;

    let deleted = svc.delete_client(&unknown).await.unwrap();
    let deleted_on_failing_bus = failing_svc.delete_client(&unknown).await;
    let appended = client_deleted_events(&pool, &unknown).await;

    assert!(!deleted, "an unknown client deletes nothing");
    assert!(
        !deleted_on_failing_bus.unwrap(),
        "an unknown client's delete must not reach the append"
    );
    assert_eq!(appended, 0, "an unknown client's delete must append nothing");
}

/// A revoke that waits on a mint's user lock stamps `revoked_at` after that mint
/// commits, though its own transaction began first: every token the mint issued has
/// `iat <= revoked_at`. A stamp of the revoke's `now()` would be earlier than the mint's.
#[tokio::test(flavor = "multi_thread")]
async fn a_user_revocation_waiting_on_a_mint_is_stamped_after_the_mint() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (pid, _) = registered(&svc, "RevRace").await;

    let mut revoker = pool.begin().await.unwrap();
    let revoker_now: String = sqlx::query_scalar("SELECT now()::text")
        .fetch_one(&mut *revoker)
        .await
        .unwrap();
    let mut minter = pool.begin().await.unwrap();
    let mint_now: String = sqlx::query_scalar("SELECT now()::text")
        .fetch_one(&mut *minter)
        .await
        .unwrap();
    let minter_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *minter)
        .await
        .unwrap();
    svc.store
        .insert_family_tx(
            &mut minter,
            &pid,
            TEST_CLIENT_ID,
            None,
            store::SessionMeta::kind("other"),
        )
        .await
        .unwrap();

    let revoke = tokio::spawn({
        let (svc, pid) = (svc.clone(), pid.clone());
        async move {
            let killed = svc.store.kill_user_families_tx(&mut revoker, &pid).await;
            (revoker, killed)
        }
    });
    assert!(
        blocked_query(&pool, minter_pid).await.is_some(),
        "the revoke never waited on the mint"
    );
    minter.commit().await.unwrap();
    let (revoker, killed) = revoke.await.unwrap();
    assert_eq!(killed.unwrap(), Some(2), "the registration family and the minted one");
    revoker.commit().await.unwrap();

    let (revoker_first, after_mint): (bool, bool) = sqlx::query_as(
        "SELECT $3::timestamptz < $2::timestamptz, revoked_at >= $2::timestamptz            FROM accounts.token_revocations WHERE user_id = $1::uuid",
    )
    .bind(&pid)
    .bind(&mint_now)
    .bind(&revoker_now)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(revoker_first, "the revoke's transaction must start before the mint's");
    assert!(after_mint, "revoked_at is before the mint's iat");

    cleanup_user(&pool, &pid).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn token_state_serves_the_keys_and_the_live_revocations() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (family, user, gone) = (
        random_uuid(&pool).await,
        random_uuid(&pool).await,
        random_uuid(&pool).await,
    );
    let client = format!("t-{}", suffix());
    let base = Tokens::unix_now() - 100;
    sqlx::query(
        "INSERT INTO accounts.token_revocations (family_id, user_id, client_id, revoked_at, expires_at)          VALUES ($1::uuid, NULL, NULL, now(), now() + interval '1 hour'),                 (NULL, $2::uuid, NULL, to_timestamp($4::float8 - 50), now() + interval '1 hour'),                 (NULL, $2::uuid, NULL, to_timestamp($4::float8 + 0.25), now() + interval '1 hour'),                 (NULL, NULL, $3, to_timestamp($4::float8), now() + interval '1 hour'),                 (NULL, $5::uuid, NULL, now() - interval '2 hours', now() - interval '1 second')",
    )
    .bind(&family)
    .bind(&user)
    .bind(&client)
    .bind(base as f64)
    .bind(&gone)
    .execute(&pool)
    .await
    .unwrap();

    let state = svc.token_state().await.unwrap();
    assert_eq!(state.issuer, accountsapi::DEFAULT_OIDC_ISSUER);
    let active: String = sqlx::query_scalar("SELECT kid FROM accounts.signing_keys WHERE status = 'active'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        state.keys.iter().any(|k| k.kid == active),
        "the active key {active} is missing"
    );
    assert!(state.revoked_families.contains(&family));
    let cut_off = |list: &[accountsapi::Revoked], id: &str| {
        list.iter()
            .filter(|r| r.id == id)
            .map(|r| r.revoked_at_unix)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        cut_off(&state.revoked_users, &user),
        [base + 1],
        "two rows fold into the later, rounded up"
    );
    assert_eq!(cut_off(&state.revoked_clients, &client), [base]);
    assert!(
        cut_off(&state.revoked_users, &gone).is_empty(),
        "an expired revocation was served"
    );

    let tokens = &svc.tokens;
    let sid = random_uuid(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    for (sub, client_id, cut) in [(&user, TEST_CLIENT_ID, base + 1), (&sid, client.as_str(), base)] {
        let at_cut = tokens.claims(sub, &sid, &swarog_mint(client_id, cut));
        let refused = tokens.sign(&mut conn, &at_cut).await.unwrap();
        assert_eq!(
            Tokens::verify_against(&state, &refused, cut),
            None,
            "iat == revoked_at verified"
        );
        let after = tokens.claims(sub, &sid, &swarog_mint(client_id, cut + 1));
        let accepted = tokens.sign(&mut conn, &after).await.unwrap();
        assert_eq!(
            Tokens::verify_against(&state, &accepted, cut + 1),
            Some(after),
            "iat > revoked_at refused"
        );
    }
    let in_family = tokens.claims(&sid, &family, &swarog_mint(TEST_CLIENT_ID, base + 10));
    let revoked_family = tokens.sign(&mut conn, &in_family).await.unwrap();
    assert_eq!(
        Tokens::verify_against(&state, &revoked_family, base + 10),
        None,
        "a revoked family verified"
    );

    sqlx::query(
        "DELETE FROM accounts.token_revocations           WHERE family_id = $1::uuid OR user_id IN ($2::uuid, $4::uuid) OR client_id = $3",
    )
    .bind(&family)
    .bind(&user)
    .bind(&client)
    .bind(&gone)
    .execute(&pool)
    .await
    .unwrap();
}

/// A pool of one connection, so a mint that asked the pool for a second connection while
/// holding its transaction's would wait out `acquire_timeout` and fail. The register reads
/// the empty key cache and the refresh one stale past the cache TTL; both read it on their
/// own transaction.
#[tokio::test(flavor = "multi_thread")]
async fn a_mint_and_a_refresh_read_a_stale_signing_key_on_their_own_connection() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    let Some(pool) = test_pool().await else { return };
    let (ctx, _svc) = wired(&pool).await;
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&dsn)
        .await
        .unwrap();
    let base = Instant::now();
    let elapsed = Arc::new(AtomicU64::new(0));
    let clock: crate::signing_keys::Clock = {
        let elapsed = elapsed.clone();
        Arc::new(move || base + Duration::from_secs(elapsed.load(Ordering::SeqCst)))
    };
    let svc = Service {
        tokens: Tokens::with_clock(
            one.clone(),
            "accounts",
            accountsapi::DEFAULT_OIDC_ISSUER.to_string(),
            Arc::new(OnceLock::from(dev_kek())),
            clock,
        ),
        store: Store { pool: one },
        bus: ctx.bus().clone(),
        open_registration: true,
        providers: OnceLock::new(),
        authz: OnceLock::new(),
        argon_permits: Arc::new(Semaphore::new(2)),
        login_slots: Arc::new(Semaphore::new(32)),
        verifier: Arc::new(ArgonVerifier),
    };

    let sess = svc
        .register(
            format!("one-conn-{}@test.local", suffix()),
            "pw".into(),
            "oneconn".into(),
            test_client(),
        )
        .await
        .unwrap();
    elapsed.store(crate::jwt::ACTIVE_KEY_CACHE_TTL.as_secs() + 1, Ordering::SeqCst);
    let next = svc.refresh(sess.refresh_token.clone()).await.unwrap();
    assert!(
        svc.tokens.verify_access(&next.token).await.unwrap().is_some(),
        "the refreshed token did not verify"
    );
}

/// Writes a live cut-off for user `user` or client `client` stamped `ahead` seconds past the
/// database clock (a revoke stamped while the app clock lags it), and answers it rounded up
/// to the second, as every verifier compares it.
async fn cut_off(pool: &PgPool, user: Option<&str>, client: Option<&str>, ahead: f64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts.token_revocations (user_id, client_id, revoked_at, expires_at) \
         VALUES ($1::uuid, $2, now() + make_interval(secs => $3), now() + interval '1 hour') \
         RETURNING ceil(extract(epoch FROM revoked_at))::int8",
    )
    .bind(user)
    .bind(client)
    .bind(ahead)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Asserts that a login and a refresh after a cut-off `cut` mint tokens that verify, and that
/// tokens of `sub` and `client_id` issued at or before it stay refused.
async fn assert_minted_past(svc: &Service, cut: i64, sub: &str, client_id: &str, email: &str) {
    let login = svc
        .login(email.to_string(), "pw".into(), client_id.to_string())
        .await
        .unwrap();
    let refreshed = svc.refresh(login.refresh_token.clone()).await.unwrap();
    for (what, token) in [("login", &login.token), ("refresh", &refreshed.token)] {
        let claims = svc.tokens.verify_access(token).await.unwrap();
        let claims = claims.unwrap_or_else(|| panic!("the {what} after the cut-off minted a refused token"));
        assert!(claims.iat > cut, "the {what} token's iat is not past the cut-off");
        assert_eq!(claims.exp, claims.iat + crate::jwt::ACCESS_TTL_SECS);
    }
    let access_expiry: i64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM f.access_expires_at)::int8 FROM accounts.token_families f \
           JOIN accounts.refresh_tokens t ON t.family_id = f.id WHERE t.token = $1",
    )
    .bind(&refreshed.refresh_token)
    .fetch_one(&svc.store.pool)
    .await
    .unwrap();
    let refreshed_claims = svc.tokens.verify_access(&refreshed.token).await.unwrap().unwrap();
    assert_eq!(
        access_expiry, refreshed_claims.exp,
        "the family's access expiry is not its token's exp"
    );

    let mut conn = svc.store.pool.acquire().await.unwrap();
    for iat in [cut - 100, cut] {
        let sid = random_uuid(&svc.store.pool).await;
        let claims = svc.tokens.claims(sub, &sid, &swarog_mint(client_id, iat));
        let before = svc.tokens.sign(&mut conn, &claims).await.unwrap();
        assert_eq!(
            svc.tokens.verify_access(&before).await.unwrap(),
            None,
            "a token issued at {iat} verified"
        );
    }
}

/// A login and a refresh right after a user revocation stamped ahead of the app clock
/// mint a token that verifies: its `iat` is raised past the rounded-up cut-off, while a
/// token issued at or before the cut-off stays refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_mint_after_a_user_cut_off_verifies_and_one_before_it_stays_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("cut-user-{}@test.local", suffix());
    let pid = svc
        .register(email.clone(), "pw".into(), "CutUser".into(), test_client())
        .await
        .unwrap()
        .user_id;
    let cut = cut_off(&pool, Some(&pid), None, 5.0).await;
    assert_minted_past(&svc, cut, &pid, TEST_CLIENT_ID, &email).await;
    cleanup_user(&pool, &pid).await;
}

/// The same for a client cut-off: a login and a refresh through that client mint a token
/// that verifies, and a token of the client issued at or before the cut-off stays refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_mint_after_a_client_cut_off_verifies_and_one_before_it_stays_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let client = insert_client(&pool, &accountsapi::grant_types::ALL[..]).await;
    let email = format!("cut-client-{}@test.local", suffix());
    let pid = svc
        .register(email.clone(), "pw".into(), "CutClient".into(), client.clone())
        .await
        .unwrap()
        .user_id;
    let cut = cut_off(&pool, None, Some(&client), 5.0).await;
    assert_minted_past(&svc, cut, &pid, &client, &email).await;
    cleanup_user(&pool, &pid).await;
    delete_client(&pool, &client).await;
}

/// A second user revocation in the same second as the first still refuses a token minted
/// between them: that token's `iat` is one second past the first cut-off, so the second is
/// stamped at least one second past the first.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_user_revocation_refuses_a_token_minted_past_the_first() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("cut-twice-{}@test.local", suffix());
    let pid = svc
        .register(email.clone(), "pw".into(), "CutTwice".into(), test_client())
        .await
        .unwrap()
        .user_id;
    cut_off(&pool, Some(&pid), None, 5.0).await;
    let between = svc.login(email, "pw".into(), test_client()).await.unwrap();
    assert!(svc.tokens.verify_access(&between.token).await.unwrap().is_some());

    let mut tx = pool.begin().await.unwrap();
    assert!(svc
        .store
        .revoke_user_families_tx(&mut tx, &pid)
        .await
        .unwrap()
        .is_some());
    tx.commit().await.unwrap();
    assert_eq!(
        svc.tokens.verify_access(&between.token).await.unwrap(),
        None,
        "a token minted past the first cut-off survived the second"
    );
    cleanup_user(&pool, &pid).await;
}

/// Leaves user `user_id` one family whose refresh token has expired and whose access
/// token expired `ago` ago.
async fn expire_tokens(pool: &PgPool, user_id: &str, ago: &str) {
    sqlx::query("UPDATE accounts.refresh_tokens SET expires_at = now() - interval '1 second' WHERE user_id = $1::uuid")
        .bind(user_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts.token_families SET access_expires_at = now() - $2::interval WHERE user_id = $1::uuid")
        .bind(user_id)
        .bind(ago)
        .execute(pool)
        .await
        .unwrap();
}

/// A family whose access token expired inside `ACCESS_EXP_LEEWAY` still verifies, so the
/// prune keeps it and Revoke all counts it and writes the user row; past the leeway it
/// counts nothing.
#[tokio::test(flavor = "multi_thread")]
async fn revoke_all_counts_a_family_whose_token_is_inside_the_exp_leeway() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (pid, _) = registered(&svc, "RevLeeway").await;
    expire_tokens(&pool, &pid, "10 seconds").await;

    let mut prune = pool.begin().await.unwrap();
    svc.store.prune_expired_token_rows(&mut prune).await.unwrap();
    prune.commit().await.unwrap();
    let families: i64 =
        sqlx::query_scalar("SELECT count(*)::int8 FROM accounts.token_families WHERE user_id = $1::uuid")
            .bind(&pid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        families, 1,
        "the prune deleted a family whose access token still verifies"
    );

    let mut tx = pool.begin().await.unwrap();
    let revoked = svc.store.revoke_user_families_tx(&mut tx, &pid).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(revoked, Some(1), "Revoke all skipped a family inside the leeway");
    assert_eq!(revocations(&pool, "user_id", &pid).await, 1);
    cleanup_user(&pool, &pid).await;

    let (past, _) = registered(&svc, "RevPastLeeway").await;
    expire_tokens(&pool, &past, "1 minute").await;
    let mut tx = pool.begin().await.unwrap();
    let revoked = svc.store.revoke_user_families_tx(&mut tx, &past).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(revoked, Some(0), "a family past the leeway still counted");
    cleanup_user(&pool, &past).await;
}

/// A login whose `iat` a cut-off of one kind raised past the clock is refused by a later
/// revocation of the other kind stamped by the clock: a client delete after a user cut-off,
/// and a user revocation after a client cut-off. Each revocation is stamped at or past the
/// newest `iat` of the families it covers.
#[tokio::test(flavor = "multi_thread")]
async fn a_revocation_refuses_a_mint_raised_past_the_other_kinds_cut_off() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let client = insert_client(&pool, &accountsapi::grant_types::ALL[..]).await;
    let email = format!("cross-client-{}@test.local", suffix());
    let pid = svc
        .register(email.clone(), "pw".into(), "CrossClient".into(), client.clone())
        .await
        .unwrap()
        .user_id;
    let cut = cut_off(&pool, Some(&pid), None, 600.0).await;
    let raised = svc.login(email, "pw".into(), client.clone()).await.unwrap();
    let claims = svc
        .tokens
        .verify_access(&raised.token)
        .await
        .unwrap()
        .expect("the raised login did not verify");
    assert_eq!(claims.iat, cut + 1, "the user cut-off did not raise the login's iat");
    assert!(svc.delete_client(&client).await.unwrap());
    assert_eq!(
        svc.tokens.verify_access(&raised.token).await.unwrap(),
        None,
        "a client delete let through a token its user cut-off raised past the clock"
    );
    cleanup_user(&pool, &pid).await;

    let client = insert_client(&pool, &accountsapi::grant_types::ALL[..]).await;
    let email = format!("cross-user-{}@test.local", suffix());
    let pid = svc
        .register(email.clone(), "pw".into(), "CrossUser".into(), client.clone())
        .await
        .unwrap()
        .user_id;
    let cut = cut_off(&pool, None, Some(&client), 600.0).await;
    let raised = svc.login(email, "pw".into(), client.clone()).await.unwrap();
    let claims = svc
        .tokens
        .verify_access(&raised.token)
        .await
        .unwrap()
        .expect("the raised login did not verify");
    assert_eq!(claims.iat, cut + 1, "the client cut-off did not raise the login's iat");
    let mut tx = pool.begin().await.unwrap();
    assert!(svc.store.kill_user_families_tx(&mut tx, &pid).await.unwrap().is_some());
    tx.commit().await.unwrap();
    assert_eq!(
        svc.tokens.verify_access(&raised.token).await.unwrap(),
        None,
        "a user revocation let through a token its client cut-off raised past the clock"
    );
    cleanup_user(&pool, &pid).await;
    delete_client(&pool, &client).await;
}

/// A family whose access token is in its last accepted second, `exp` plus
/// `ACCESS_EXP_LEEWAY` with the clock floored as every verifier floors it, still verifies:
/// the prune keeps it and Revoke all counts it. One transaction pins `now()` for the stamp,
/// the prune and the revoke, so no real clock is raced.
#[tokio::test(flavor = "multi_thread")]
async fn revoke_all_counts_a_family_in_the_last_second_of_the_exp_leeway() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (pid, _) = registered(&svc, "RevBoundary").await;
    let leeway = accountsapi::ACCESS_EXP_LEEWAY.as_secs() as i64;

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE accounts.refresh_tokens SET expires_at = now() - interval '1 second' WHERE user_id = $1::uuid")
        .bind(&pid)
        .execute(&mut *tx)
        .await
        .unwrap();
    let (family, exp, now): (String, i64, i64) = sqlx::query_as(
        "UPDATE accounts.token_families \
            SET access_expires_at = date_trunc('second', now()) - $2::int8 * interval '1 second' \
          WHERE user_id = $1::uuid \
          RETURNING id::text, extract(epoch FROM access_expires_at)::int8, \
                    floor(extract(epoch FROM now()))::int8",
    )
    .bind(&pid)
    .bind(leeway)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(now, exp + leeway);
    let claims = svc.tokens.claims(
        &pid,
        &family,
        &swarog_mint(TEST_CLIENT_ID, exp - crate::jwt::ACCESS_TTL_SECS),
    );
    let token = svc.tokens.sign(&mut tx, &claims).await.unwrap();
    let snapshot = svc.tokens.snapshot().await.unwrap();
    assert!(
        Tokens::verify_against(&snapshot, &token, now).is_some(),
        "the boundary second's token did not verify"
    );

    svc.store.prune_expired_token_rows(&mut tx).await.unwrap();
    let families: i64 =
        sqlx::query_scalar("SELECT count(*)::int8 FROM accounts.token_families WHERE user_id = $1::uuid")
            .bind(&pid)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(
        families, 1,
        "the prune deleted a family in the last second its token verifies"
    );
    let revoked = svc.store.revoke_user_families_tx(&mut tx, &pid).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(
        revoked,
        Some(1),
        "Revoke all skipped a family in the last second of the leeway"
    );
    cleanup_user(&pool, &pid).await;
}
