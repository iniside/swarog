//! The sealed OIDC signing keys: the KEK and issuer parses, seal/open, and what
//! `migrate_signing_keys` guarantees at boot. Tests that need an empty or stale table run it
//! on a scratch schema, so the shared `accounts.signing_keys` only ever holds keys sealed with
//! the dev KEK.

use super::hosted_login::client;
use super::*;
use crate::jwt::Tokens;
use crate::signing_keys::{
    self, kek_from, migrate_signing_keys, oidc_issuer, open, required_kek, reseal_in, seal, thumbprint, Clock, NewKey,
    SigningKek, SigningKeys, JWKS_CACHE_TTL, PUBLISH_WINDOW,
};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use ring::signature::{
    EcdsaKeyPair, KeyPair as _, UnparsedPublicKey, ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING,
};
use std::ffi::OsString;
use std::time::{Duration, Instant};

fn os(value: &str) -> Option<OsString> {
    Some(value.into())
}

fn other_kek() -> SigningKek {
    SigningKek::parse(crate::KEK_ENV, &STANDARD.encode([9u8; 32])).unwrap()
}

async fn scratch_schema(pool: &PgPool, label: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("accounts_keys_{label}_{}_{nanos}", std::process::id());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(pool)
        .await
        .unwrap();
    schema
}

/// A scratch schema after one boot under the dev KEK: the table, its index and one active key.
async fn booted_schema(pool: &PgPool, label: &str) -> String {
    let schema = scratch_schema(pool, label).await;
    migrate_signing_keys(pool, &schema, &dev_kek()).await.unwrap();
    schema
}

async fn drop_schema(pool: &PgPool, schema: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(pool)
        .await
        .unwrap();
}

/// `(kid, status, public_jwk, sealed_key, nonce)`.
type KeyRow = (String, String, String, Vec<u8>, Vec<u8>);

/// Every row, by kid.
async fn key_rows(pool: &PgPool, schema: &str) -> Vec<KeyRow> {
    // COLLATE "C" orders kids byte-wise, as Rust sorts them, under any database collation.
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT kid, status, public_jwk::text, sealed_key, nonce FROM {schema}.signing_keys \
         ORDER BY kid COLLATE \"C\""
    )))
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Inserts `key` into `{schema}.signing_keys` with `status`, storing `public_jwk` as its JWK.
async fn insert_key(pool: &PgPool, schema: &str, key: &NewKey, status: &str, public_jwk: &serde_json::Value) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {schema}.signing_keys (kid, alg, sealed_key, nonce, public_jwk, status) \
         VALUES ($1, 'ES256', $2, $3, $4::jsonb, $5)"
    )))
    .bind(&key.kid)
    .bind(&key.sealed_key)
    .bind(&key.nonce)
    .bind(public_jwk.to_string())
    .bind(status)
    .execute(pool)
    .await
    .unwrap();
}

/// Asserts `refused` is the does-not-open failure naming `kid`, with its remedy.
fn assert_open_remedy(refused: anyhow::Result<()>, schema: &str, kid: &str) {
    let err = format!("{:#}", refused.expect_err("a key that does not open must fail boot"));
    assert!(
        err.contains(&format!("signing key {kid} in {schema}.signing_keys")),
        "{err}"
    );
    assert!(
        err.contains(&format!(
            "Remedy: restore the previous ACCOUNTS_SIGNING_KEK, or DROP TABLE \
             {schema}.signing_keys (invalidates issued tokens)."
        )),
        "{err}"
    );
}

#[test]
fn the_dev_kek_parses_through_the_real_parser() {
    assert!(required_kek(os(testdb::DEV_ACCOUNTS_SIGNING_KEK)).is_ok());
}

#[test]
fn a_missing_blank_or_malformed_kek_is_refused_without_echoing_it() {
    assert!(kek_from(None).unwrap().is_none());
    let missing = required_kek(None).unwrap_err().to_string();
    assert!(missing.contains("ACCOUNTS_SIGNING_KEK is required"), "{missing}");

    let mut trailing_bits = STANDARD.encode([0u8; 32]).into_bytes();
    trailing_bits[42] = b'B';
    let trailing_bits = String::from_utf8(trailing_bits).unwrap();
    let spaced = format!(" {}", testdb::DEV_ACCOUNTS_SIGNING_KEK);
    let malformed = [
        String::new(),
        "   ".into(),
        "hunter2".into(),
        STANDARD.encode([7u8; 16]),
        STANDARD.encode([7u8; 33]),
        URL_SAFE.encode([0xfbu8; 32]),
        STANDARD_NO_PAD.encode([7u8; 32]),
        trailing_bits,
        spaced,
    ];
    for bad in &malformed {
        let err = format!("{:#}", required_kek(os(bad)).unwrap_err());
        assert!(err.contains("invalid ACCOUNTS_SIGNING_KEK"), "{bad:?}: {err}");
        if !bad.trim().is_empty() {
            assert!(!err.contains(bad.trim()), "the error echoes the KEK: {err}");
        }
    }
    assert_eq!(format!("{:?}", dev_kek()), "SigningKek(..)");
}

#[test]
fn the_issuer_defaults_to_the_monolith_and_refuses_every_other_shape() {
    assert_eq!(oidc_issuer(None).unwrap(), accountsapi::DEFAULT_OIDC_ISSUER);
    for good in [
        accountsapi::DEFAULT_OIDC_ISSUER,
        "http://127.0.0.1:8082/accounts/oidc",
        "https://auth.example.com/accounts/oidc",
    ] {
        assert_eq!(oidc_issuer(os(good)).unwrap(), good);
    }
    for bad in [
        "",
        "hunter2",
        "/accounts/oidc",
        "ftp://auth.example.com/accounts/oidc",
        "http://auth.example.com/accounts/oidc/",
        "http://auth.example.com/accounts",
        "http://auth.example.com/accounts/oidc/x",
        "http://auth.example.com/accounts/oidc?x=1",
        "http://auth.example.com/accounts/oidc?",
        "http://auth.example.com/accounts/oidc#top",
        "http://auth.example.com/accounts/oidc#",
        "http://user:pass@auth.example.com/accounts/oidc",
        "HTTP://auth.example.com/accounts/oidc",
        "http://auth.example.com:80/accounts/oidc",
    ] {
        let err = oidc_issuer(os(bad)).unwrap_err().to_string();
        assert!(err.contains("invalid ACCOUNTS_OIDC_ISSUER"), "{bad:?}: {err}");
    }
}

#[test]
fn a_sealed_key_opens_only_with_its_kek_kid_nonce_and_ciphertext() {
    let kek = dev_kek();
    let (nonce, sealed) = seal(&kek, "kid-a", b"pkcs8 der").unwrap();
    assert_eq!(open(&kek, "kid-a", &nonce, &sealed).as_deref(), Some(&b"pkcs8 der"[..]));
    assert!(
        open(&kek, "kid-b", &nonce, &sealed).is_none(),
        "another kid (AAD) opened it"
    );
    assert!(
        open(&other_kek(), "kid-a", &nonce, &sealed).is_none(),
        "another KEK opened it"
    );
    let mut moved_nonce = nonce.clone();
    moved_nonce[0] ^= 1;
    assert!(
        open(&kek, "kid-a", &moved_nonce, &sealed).is_none(),
        "another nonce opened it"
    );
    assert!(
        open(&kek, "kid-a", &nonce[..11], &sealed).is_none(),
        "a short nonce opened it"
    );
    for at in [0, sealed.len() - 1] {
        let mut flipped = sealed.clone();
        flipped[at] ^= 1;
        assert!(
            open(&kek, "kid-a", &nonce, &flipped).is_none(),
            "byte {at} flipped and opened"
        );
    }
    let (again, _) = seal(&kek, "kid-a", b"pkcs8 der").unwrap();
    assert_ne!(nonce, again, "every seal draws a fresh nonce");
}

/// `migrate` resolves the KEK before it touches the pool: with no KEK from register and none
/// in the env value, a context with no pool still fails naming the variable, not the pool; a KEK
/// register parsed wins over the missing value and gets as far as the pool.
#[tokio::test]
async fn migrate_resolves_the_kek_before_the_pool() {
    let ctx = Context::new();
    let err = Accounts::new().migrate_with(&ctx, None).await.unwrap_err().to_string();
    assert!(err.contains("ACCOUNTS_SIGNING_KEK is required"), "{err}");
    assert!(!err.contains("DB pool"), "the pool was reached before the KEK: {err}");

    let err = Accounts::with_signing_kek(dev_kek())
        .migrate_with(&ctx, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("DB pool"), "a register-parsed KEK did not win: {err}");
}

/// First boot inserts one active key whose JWK is the opened private key's public half and
/// whose kid is its RFC 7638 thumbprint; a second boot adds none.
#[tokio::test(flavor = "multi_thread")]
async fn first_boot_inserts_one_active_key_and_a_second_boot_adds_none() {
    let Some(pool) = test_pool().await else { return };
    let schema = scratch_schema(&pool, "boot").await;
    let first = migrate_signing_keys(&pool, &schema, &dev_kek()).await;
    let after_first = key_rows(&pool, &schema).await;
    let second = migrate_signing_keys(&pool, &schema, &dev_kek()).await;
    let after_second = key_rows(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    first.unwrap();
    second.unwrap();
    assert_eq!(after_first, after_second, "a second boot changed the keys");
    let [(kid, status, jwk, sealed, nonce)] = &after_first[..] else {
        panic!("first boot left {} rows", after_first.len())
    };
    assert_eq!(status, "active");
    let jwk: serde_json::Value = serde_json::from_str(jwk).unwrap();
    let mut members: Vec<&str> = jwk.as_object().unwrap().keys().map(String::as_str).collect();
    members.sort_unstable();
    assert_eq!(members, ["alg", "crv", "kid", "kty", "use", "x", "y"]);
    assert_eq!(
        (&jwk["kty"], &jwk["crv"], &jwk["alg"], &jwk["use"]),
        (
            &serde_json::json!("EC"),
            &serde_json::json!("P-256"),
            &serde_json::json!("ES256"),
            &serde_json::json!("sig"),
        )
    );
    let (x, y) = (jwk["x"].as_str().unwrap(), jwk["y"].as_str().unwrap());
    assert_eq!(kid, &thumbprint(x, y));
    assert_eq!(jwk["kid"], serde_json::json!(kid));

    let der = open(&dev_kek(), kid, nonce, sealed).expect("the row opens under the dev KEK");
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &ring::rand::SystemRandom::new()).unwrap();
    let point = pair.public_key().as_ref();
    assert_eq!(URL_SAFE_NO_PAD.encode(&point[1..33]), x);
    assert_eq!(URL_SAFE_NO_PAD.encode(&point[33..]), y);
}

/// Waits until `want` INSERTs into `{schema}.signing_keys` queue behind a held table lock.
async fn wait_for_parked_inserts(pool: &PgPool, schema: &str, want: i64) {
    let parked = async {
        loop {
            let (n,): (i64,) = sqlx::query_as(
                "SELECT count(*) FROM pg_locks \
                 WHERE relation = $1::regclass AND mode = 'RowExclusiveLock' AND NOT granted",
            )
            .bind(format!("{schema}.signing_keys"))
            .fetch_one(pool)
            .await
            .unwrap();
            if n == want {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(60), parked)
        .await
        .expect("the boots never queued their INSERTs behind the held lock");
}

/// Two boots under different KEKs both read a table without an active key, and a held SHARE
/// lock parks both INSERTs until both have read. The boot whose insert lands second inserts
/// nothing, re-reads and fails to open the winner's key: one boot fails with the remedy and
/// the winner's key is the only row.
#[tokio::test(flavor = "multi_thread")]
async fn a_boot_that_loses_the_insert_race_opens_the_winners_key() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "race").await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {schema}.signing_keys")))
        .execute(&pool)
        .await
        .unwrap();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "LOCK TABLE {schema}.signing_keys IN SHARE MODE"
    )))
    .execute(&mut *gate)
    .await
    .unwrap();
    let boot = |kek: SigningKek| {
        let (pool, schema) = (pool.clone(), schema.clone());
        tokio::spawn(async move { migrate_signing_keys(&pool, &schema, &kek).await })
    };
    let (dev, other) = (boot(dev_kek()), boot(other_kek()));
    wait_for_parked_inserts(&pool, &schema, 2).await;
    gate.commit().await.unwrap();
    let outcomes = [(dev_kek(), dev.await.unwrap()), (other_kek(), other.await.unwrap())];
    let after = key_rows(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    let [(kid, status, _, sealed, nonce)] = &after[..] else {
        panic!("the race left {} rows: {outcomes:?}", after.len())
    };
    assert_eq!(status, "active");
    let (winners, losers): (Vec<_>, Vec<_>) = outcomes.into_iter().partition(|(_, o)| o.is_ok());
    let ([(winner, _)], [(_, lost)]) = (&winners[..], &losers[..]) else {
        panic!("want one boot to win and one to fail: {winners:?} {losers:?}")
    };
    assert!(
        open(winner, kid, nonce, sealed).is_some(),
        "the row is not the winner's key"
    );
    let err = format!("{:#}", lost.as_ref().unwrap_err());
    assert!(
        err.contains(&format!("signing key {kid} in {schema}.signing_keys")),
        "{err}"
    );
    assert!(
        err.contains("Remedy: restore the previous ACCOUNTS_SIGNING_KEK"),
        "{err}"
    );
}

/// A KEK that did not seal the active key fails boot with the remedy and writes no row.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_kek_fails_boot_with_the_remedy_and_writes_no_row() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "wrongkek").await;
    let before = key_rows(&pool, &schema).await;
    let refused = migrate_signing_keys(&pool, &schema, &other_kek()).await;
    let after = key_rows(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    assert_open_remedy(refused, &schema, &before[0].0);
    assert_eq!(before, after);
}

/// A table whose only key is retiring, under a KEK that did not seal it, fails boot before
/// any insert: a new active key sealed under the wrong KEK would stop the restored KEK from
/// booting.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_kek_over_only_a_retiring_key_fails_before_inserting() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "retiringonly").await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys SET status = 'retiring'"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let before = key_rows(&pool, &schema).await;
    let refused = migrate_signing_keys(&pool, &schema, &other_kek()).await;
    let after = key_rows(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    assert_open_remedy(refused, &schema, &before[0].0);
    assert_eq!(before, after);
}

/// A key that decrypts under the KEK but is not PKCS#8 fails boot with the remedy.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_decrypts_but_is_not_pkcs8_fails_boot() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "corrupt").await;
    let kid = key_rows(&pool, &schema).await.remove(0).0;
    let (nonce, sealed) = seal(&dev_kek(), &kid, b"not pkcs8").unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys SET sealed_key = $1, nonce = $2"
    )))
    .bind(&sealed)
    .bind(&nonce)
    .execute(&pool)
    .await
    .unwrap();
    let before = key_rows(&pool, &schema).await;
    let refused = migrate_signing_keys(&pool, &schema, &dev_kek()).await;
    let after = key_rows(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    assert_open_remedy(refused, &schema, &kid);
    assert_eq!(before, after);
}

/// A retiring key sealed under another KEK fails boot even beside an active key that opens.
#[tokio::test(flavor = "multi_thread")]
async fn a_retiring_key_under_another_kek_fails_boot() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "staleretiring").await;
    let stale = NewKey::generate(&other_kek()).unwrap();
    insert_key(&pool, &schema, &stale, "retiring", &stale.public_jwk).await;
    let before = key_rows(&pool, &schema).await;
    let refused = migrate_signing_keys(&pool, &schema, &dev_kek()).await;
    let after = key_rows(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    assert_open_remedy(refused, &schema, &stale.kid);
    assert_eq!(before, after);
}

/// A table of another shape, missing columns or carrying an extra one, is refused with the
/// drop remedy before the DDL or the insert touch it.
#[tokio::test(flavor = "multi_thread")]
async fn a_signing_keys_table_of_another_shape_is_refused_with_the_drop_remedy() {
    let Some(pool) = test_pool().await else { return };
    let shapes = [
        ("narrow", "kid text PRIMARY KEY, private_pem text NOT NULL"),
        (
            "wide",
            "kid text PRIMARY KEY, alg text NOT NULL, sealed_key bytea NOT NULL, \
             nonce bytea NOT NULL, public_jwk jsonb NOT NULL, status text NOT NULL, \
             created_at timestamptz NOT NULL DEFAULT now(), rotated_by text",
        ),
    ];
    for (label, columns) in shapes {
        let schema = scratch_schema(&pool, label).await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE {schema}.signing_keys ({columns})"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let refused = migrate_signing_keys(&pool, &schema, &dev_kek()).await;
        let (rows,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {schema}.signing_keys"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        drop_schema(&pool, &schema).await;

        let err = format!("{:#}", refused.expect_err("a stale signing_keys must refuse boot"));
        assert!(
            err.contains(&format!(
                "has another shape than this build creates. Remedy: DROP TABLE \
                 {schema}.signing_keys; and reboot"
            )),
            "{label}: {err}"
        );
        assert_eq!(rows, 0, "{label}");
    }
}

/// The JWKS lists the active and the retiring key as their public JWKs, without the `d` a
/// stored JWK carries, and not the retired key; each listed key verifies an ES256 signature made
/// with the private key its row opens to.
#[tokio::test(flavor = "multi_thread")]
async fn the_jwks_lists_the_live_public_keys_and_each_verifies_its_own_signature() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "jwks").await;
    let retiring = NewKey::generate(&dev_kek()).unwrap();
    let mut with_private_member = retiring.public_jwk.clone();
    with_private_member["d"] = serde_json::json!("a private scalar");
    insert_key(&pool, &schema, &retiring, "retiring", &with_private_member).await;
    let retired = NewKey::generate(&dev_kek()).unwrap();
    insert_key(&pool, &schema, &retired, "retired", &retired.public_jwk).await;
    let rows = key_rows(&pool, &schema).await;
    let set = SigningKeys::with_clock(pool.clone(), &schema, Arc::new(Instant::now))
        .jwks()
        .await;
    drop_schema(&pool, &schema).await;

    let set = serde_json::to_value(&*set.unwrap()).unwrap();
    let keys = set["keys"].as_array().unwrap();
    let mut listed: Vec<&str> = keys.iter().map(|k| k["kid"].as_str().unwrap()).collect();
    listed.sort_unstable();
    let mut live: Vec<&str> = rows.iter().filter(|r| r.1 != "retired").map(|r| r.0.as_str()).collect();
    live.sort_unstable();
    assert_eq!(live.len(), 2, "the active and the retiring key");
    assert!(live.contains(&retiring.kid.as_str()));
    assert_eq!(listed, live, "the JWKS lists exactly the active and retiring keys");

    let rng = ring::rand::SystemRandom::new();
    for jwk in keys {
        let mut members: Vec<&str> = jwk.as_object().unwrap().keys().map(String::as_str).collect();
        members.sort_unstable();
        assert_eq!(members, ["alg", "crv", "kid", "kty", "use", "x", "y"], "{jwk}");
        assert_eq!(
            (&jwk["kty"], &jwk["crv"], &jwk["alg"], &jwk["use"]),
            (
                &serde_json::json!("EC"),
                &serde_json::json!("P-256"),
                &serde_json::json!("ES256"),
                &serde_json::json!("sig"),
            )
        );
        let kid = jwk["kid"].as_str().unwrap();
        let (_, _, _, sealed, nonce) = rows.iter().find(|r| r.0 == kid).unwrap();
        let der = open(&dev_kek(), kid, nonce, sealed).expect("the row opens under the dev KEK");
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &rng).unwrap();
        let message = format!("signed with {kid}");
        let signature = pair.sign(&rng, message.as_bytes()).unwrap();
        let mut point = vec![0x04];
        point.extend(URL_SAFE_NO_PAD.decode(jwk["x"].as_str().unwrap()).unwrap());
        point.extend(URL_SAFE_NO_PAD.decode(jwk["y"].as_str().unwrap()).unwrap());
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &point)
            .verify(message.as_bytes(), signature.as_ref())
            .unwrap_or_else(|_| panic!("the listed key {kid} does not verify its own signature"));
    }
}

/// Serves `app` on a free local port; its base URL.
async fn serve(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// With the key table dropped, a JWKS read inside the cache window still answers the set it
/// read, so it did not query the DB; the first read past the window fails on the DB and is 503,
/// and so is the next, never the set read before.
#[tokio::test(flavor = "multi_thread")]
async fn a_jwks_read_inside_the_window_skips_the_db_and_one_past_it_that_fails_is_503() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "cache").await;
    let start = Instant::now();
    let elapsed = Arc::new(std::sync::Mutex::new(Duration::ZERO));
    let clock: Clock = {
        let elapsed = elapsed.clone();
        Arc::new(move || start + *elapsed.lock().unwrap())
    };
    let keys = Arc::new(SigningKeys::with_clock(pool.clone(), &schema, clock));
    let base = serve(crate::discovery::router(accountsapi::DEFAULT_OIDC_ISSUER, keys)).await;
    let jwks = || async {
        let resp = client().get(format!("{base}/accounts/oidc/jwks")).send().await.unwrap();
        (resp.status().as_u16(), resp.text().await.unwrap())
    };

    let first = jwks().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {schema}.signing_keys")))
        .execute(&pool)
        .await
        .unwrap();
    *elapsed.lock().unwrap() = JWKS_CACHE_TTL - Duration::from_millis(1);
    let inside = jwks().await;
    *elapsed.lock().unwrap() = JWKS_CACHE_TTL;
    let past = jwks().await;
    let again = jwks().await;
    drop_schema(&pool, &schema).await;

    assert_eq!(first.0, 200, "{}", first.1);
    assert!(first.1.contains("\"kid\""), "{}", first.1);
    assert_eq!(inside, first, "a read inside the window queried the dropped table");
    assert_eq!(past.0, 503, "a failed read past the window answered {}", past.1);
    assert_eq!(again.0, 503, "a failed read past the window answered {}", again.1);
}

/// Sets the `created_at` of `kid` to `by` before the database's `now()`.
async fn age_key(pool: &PgPool, schema: &str, kid: &str, by: Duration) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys SET created_at = now() - make_interval(secs => $2) \
         WHERE kid = $1"
    )))
    .bind(kid)
    .bind(by.as_secs_f64())
    .execute(pool)
    .await
    .unwrap();
}

/// The `kid` in the header of a token `tokens` signs on a fresh connection.
async fn signing_kid(pool: &PgPool, tokens: &Tokens) -> String {
    let mut conn = pool.acquire().await.unwrap();
    let claims = serde_json::json!({ "sub": "k" });
    let token = tokens.sign_typed(&mut conn, "JWT", &claims).await.unwrap();
    jsonwebtoken::decode_header(&token).unwrap().kid.unwrap()
}

/// `(kid, status)` of every row, by kid.
async fn statuses(pool: &PgPool, schema: &str) -> Vec<(String, String)> {
    key_rows(pool, schema).await.into_iter().map(|r| (r.0, r.1)).collect()
}

/// After a rotation the old key signs while the new key's `created_at` is inside
/// `PUBLISH_WINDOW`, and the new key signs once it is past it, read past the signer's cache.
#[tokio::test(flavor = "multi_thread")]
async fn the_old_key_signs_inside_the_publish_window_and_the_new_key_after_it() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "window").await;
    let old = key_rows(&pool, &schema).await.remove(0).0;
    age_key(&pool, &schema, &old, Duration::from_secs(86_400)).await;
    let start = Instant::now();
    let elapsed = Arc::new(std::sync::Mutex::new(Duration::ZERO));
    let clock: Clock = {
        let elapsed = elapsed.clone();
        Arc::new(move || start + *elapsed.lock().unwrap())
    };
    let tokens = Tokens::with_clock(
        pool.clone(),
        &schema,
        accountsapi::DEFAULT_OIDC_ISSUER.to_string(),
        Arc::new(OnceLock::from(dev_kek())),
        clock,
    );

    let rotated = tokens.rotate_signing_key().await.unwrap();
    let after_rotation = statuses(&pool, &schema).await;
    age_key(
        &pool,
        &schema,
        &rotated.active_kid,
        PUBLISH_WINDOW - Duration::from_secs(5),
    )
    .await;
    let inside = signing_kid(&pool, &tokens).await;
    age_key(
        &pool,
        &schema,
        &rotated.active_kid,
        PUBLISH_WINDOW + Duration::from_secs(5),
    )
    .await;
    let cached = signing_kid(&pool, &tokens).await;
    *elapsed.lock().unwrap() = crate::jwt::ACTIVE_KEY_CACHE_TTL;
    let past = signing_kid(&pool, &tokens).await;
    drop_schema(&pool, &schema).await;

    assert_eq!(rotated.retiring_kid, old);
    let mut want = vec![
        (old.clone(), "retiring".to_string()),
        (rotated.active_kid.clone(), "active".to_string()),
    ];
    want.sort_unstable();
    assert_eq!(
        after_rotation, want,
        "one rotation: the old key retiring, one new active key"
    );
    assert_eq!(inside, old, "the new key signed before it was PUBLISH_WINDOW old");
    assert_eq!(cached, old, "a read inside ACTIVE_KEY_CACHE_TTL switched keys");
    assert_eq!(
        past, rotated.active_kid,
        "the old key still signs past the publish window"
    );
}

/// Two rotations leave exactly one active key, both earlier keys retiring; a table without an
/// active key refuses a rotation and keeps its rows.
#[tokio::test(flavor = "multi_thread")]
async fn rotations_keep_exactly_one_active_key_and_need_one() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "twice").await;
    let first = signing_keys::rotate_signing_key(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    let second = signing_keys::rotate_signing_key(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    let twice = statuses(&pool, &schema).await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys SET status = 'retiring'"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let refused = signing_keys::rotate_signing_key(&pool, &schema, &dev_kek()).await;
    let kept = statuses(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    assert_eq!(second.retiring_kid, first.active_kid);
    assert_eq!(twice.len(), 3, "{twice:?}");
    let active: Vec<&str> = twice.iter().filter(|r| r.1 == "active").map(|r| r.0.as_str()).collect();
    assert_eq!(active, [second.active_kid.as_str()], "{twice:?}");
    let err = format!("{:#}", refused.expect_err("a rotation without an active key"));
    assert!(err.contains("holds 0 active keys"), "{err}");
    assert_eq!(kept.len(), 3, "a refused rotation inserted a key: {kept:?}");
}

/// Waits until `want` statements queue for a lock on `{schema}.signing_keys` behind a held one.
async fn wait_for_parked_locks(pool: &PgPool, schema: &str, want: i64) {
    let parked = async {
        loop {
            let (n,): (i64,) =
                sqlx::query_as("SELECT count(*) FROM pg_locks WHERE relation = $1::regclass AND NOT granted")
                    .bind(format!("{schema}.signing_keys"))
                    .fetch_one(pool)
                    .await
                    .unwrap();
            if n == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), parked)
        .await
        .expect("the rotations never queued behind the held lock");
}

/// `(kid, status, created_at as epoch seconds)` of every row, oldest first.
async fn rows_by_age(pool: &PgPool, schema: &str) -> Vec<(String, String, f64)> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT kid, status, extract(epoch FROM created_at)::float8 FROM {schema}.signing_keys \
         ORDER BY created_at, kid"
    )))
    .fetch_all(pool)
    .await
    .unwrap()
}

/// A signer with an empty key cache over `schema`.
fn fresh_tokens(pool: &PgPool, schema: &str) -> Tokens {
    Tokens::new(
        pool.clone(),
        schema,
        accountsapi::DEFAULT_OIDC_ISSUER.to_string(),
        Arc::new(OnceLock::from(dev_kek())),
    )
}

/// Two rotations whose transactions began while a held lock parked them both: each new key's
/// `created_at` is after the lock was released, `created_at` order is status order (old keys
/// retiring, the newest active) and the second rotation retires the first one's key.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_rotations_stamp_their_keys_after_the_lock_in_status_order() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "concur").await;
    let old = key_rows(&pool, &schema).await.remove(0).0;
    age_key(&pool, &schema, &old, Duration::from_secs(86_400)).await;
    let mut gate = pool.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "LOCK TABLE {schema}.signing_keys IN SHARE ROW EXCLUSIVE MODE"
    )))
    .execute(&mut *gate)
    .await
    .unwrap();
    let rotate = || {
        let (pool, schema) = (pool.clone(), schema.clone());
        tokio::spawn(async move { signing_keys::rotate_signing_key(&pool, &schema, &dev_kek()).await })
    };
    let (a, b) = (rotate(), rotate());
    wait_for_parked_locks(&pool, &schema, 2).await;
    let (released,): (f64,) = sqlx::query_as("SELECT extract(epoch FROM clock_timestamp())::float8")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    gate.commit().await.unwrap();
    let (a, b) = (a.await.unwrap(), b.await.unwrap());
    let rows = rows_by_age(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    let (a, b) = (a.expect("rotation a"), b.expect("rotation b"));
    let (first, second) = if a.retiring_kid == old { (a, b) } else { (b, a) };
    assert_eq!(first.retiring_kid, old, "neither rotation retired the old key");
    assert_eq!(
        second.retiring_kid, first.active_kid,
        "the rotations did not run one after the other"
    );
    let order: Vec<(&str, &str)> = rows.iter().map(|r| (r.0.as_str(), r.1.as_str())).collect();
    assert_eq!(
        order,
        [
            (old.as_str(), "retiring"),
            (first.active_kid.as_str(), "retiring"),
            (second.active_kid.as_str(), "active"),
        ],
        "created_at order is not status order: {rows:?}"
    );
    for (kid, _, created) in &rows[1..] {
        assert!(
            *created > released,
            "{kid} was stamped before the lock was released: {rows:?}"
        );
    }
}

/// With no live key `PUBLISH_WINDOW` old (a first boot, or rotations inside the window) the
/// oldest live key signs.
#[tokio::test(flavor = "multi_thread")]
async fn with_no_key_past_the_window_the_oldest_live_key_signs() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "firstboot").await;
    let first = key_rows(&pool, &schema).await.remove(0).0;
    let alone = signing_kid(&pool, &fresh_tokens(&pool, &schema)).await;
    signing_keys::rotate_signing_key(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    signing_keys::rotate_signing_key(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    let three = signing_kid(&pool, &fresh_tokens(&pool, &schema)).await;
    drop_schema(&pool, &schema).await;

    assert_eq!(alone, first, "a lone fresh key did not sign");
    assert_eq!(three, first, "of three fresh keys the oldest did not sign");
}

/// Of several live keys past `PUBLISH_WINDOW` the newest signs, whether it is the active key or,
/// with the active key still inside the window, a retiring one.
#[tokio::test(flavor = "multi_thread")]
async fn of_several_keys_past_the_window_the_newest_signs() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "newest").await;
    let k0 = key_rows(&pool, &schema).await.remove(0).0;
    let kek = dev_kek();
    let rotate = || signing_keys::rotate_signing_key(&pool, &schema, &kek);
    let k1 = rotate().await.unwrap().active_kid;
    let k2 = rotate().await.unwrap().active_kid;
    age_key(&pool, &schema, &k0, Duration::from_secs(2 * 86_400)).await;
    age_key(&pool, &schema, &k1, Duration::from_secs(86_400)).await;
    age_key(&pool, &schema, &k2, PUBLISH_WINDOW + Duration::from_secs(5)).await;
    let all_past = signing_kid(&pool, &fresh_tokens(&pool, &schema)).await;
    age_key(&pool, &schema, &k2, PUBLISH_WINDOW - Duration::from_secs(5)).await;
    let active_inside = signing_kid(&pool, &fresh_tokens(&pool, &schema)).await;
    drop_schema(&pool, &schema).await;

    assert_eq!(all_past, k2, "the active key past the window did not sign");
    assert_eq!(
        active_inside, k1,
        "the newest retiring key past the window did not sign"
    );
}

/// The signer measures a key's age at its own statement: inside a transaction that began
/// before the new key was `PUBLISH_WINDOW` old, the new key signs once it is.
#[tokio::test(flavor = "multi_thread")]
async fn the_signer_measures_the_window_at_its_statement_not_its_transaction() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "stmt").await;
    let old = key_rows(&pool, &schema).await.remove(0).0;
    age_key(&pool, &schema, &old, Duration::from_secs(86_400)).await;
    let new = signing_keys::rotate_signing_key(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    let new = new.active_kid;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT now()").execute(&mut *tx).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys \
         SET created_at = clock_timestamp() - make_interval(secs => $2) WHERE kid = $1"
    )))
    .bind(&new)
    .bind((PUBLISH_WINDOW + Duration::from_secs(1)).as_secs_f64())
    .execute(&pool)
    .await
    .unwrap();
    let claims = serde_json::json!({ "sub": "k" });
    let token = fresh_tokens(&pool, &schema)
        .sign_typed(&mut tx, "JWT", &claims)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    drop_schema(&pool, &schema).await;

    let kid = jsonwebtoken::decode_header(&token).unwrap().kid.unwrap();
    assert_eq!(kid, new, "the signer measured the window at its transaction's start");
}

/// The prune retires a `retiring` key only when it is older than the active key, so a key
/// newer than the active one is never retired while it may still sign.
#[tokio::test(flavor = "multi_thread")]
async fn the_prune_retires_only_retiring_keys_older_than_the_active_key() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "retire").await;
    let older = key_rows(&pool, &schema).await.remove(0).0;
    let active = signing_keys::rotate_signing_key(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    let active = active.active_kid;
    let newer = NewKey::generate(&dev_kek()).unwrap();
    insert_key(&pool, &schema, &newer, "retiring", &newer.public_jwk).await;
    let retire_after = signing_keys::RETIRE_AFTER;
    age_key(&pool, &schema, &older, Duration::from_secs(2 * 86_400)).await;
    age_key(&pool, &schema, &active, retire_after + Duration::from_secs(60)).await;
    age_key(&pool, &schema, &newer.kid, retire_after).await;
    let mut conn = pool.acquire().await.unwrap();
    let retired = signing_keys::retire_signing_keys(&mut conn, &schema).await.unwrap();
    drop(conn);
    let after = statuses(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    assert_eq!(retired, 1, "{after:?}");
    let status = |kid: &str| after.iter().find(|r| r.0 == kid).unwrap().1.clone();
    assert_eq!(status(&older), "retired");
    assert_eq!(status(&active), "active");
    assert_eq!(
        status(&newer.kid),
        "retiring",
        "a key newer than the active key was retired"
    );
}

/// A re-seal moves every row, whatever its status, to the new KEK: each opens under it to the
/// same private key and no longer under the old, kid, status and public key unchanged, and a
/// boot under the new KEK accepts the table.
#[tokio::test(flavor = "multi_thread")]
async fn a_reseal_moves_every_key_to_the_new_kek() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "reseal").await;
    signing_keys::rotate_signing_key(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys SET status = 'retired' WHERE status = 'retiring'"
    )))
    .execute(&pool)
    .await
    .unwrap();
    signing_keys::rotate_signing_key(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    let before = key_rows(&pool, &schema).await;
    let resealed = reseal_in(&pool, &schema, &dev_kek(), &other_kek()).await.unwrap();
    let after = key_rows(&pool, &schema).await;
    let reboot = migrate_signing_keys(&pool, &schema, &other_kek()).await;
    drop_schema(&pool, &schema).await;

    let statuses: Vec<&str> = before.iter().map(|r| r.1.as_str()).collect();
    for status in ["active", "retiring", "retired"] {
        assert!(statuses.contains(&status), "{statuses:?}");
    }
    assert_eq!(resealed.kids, before.iter().map(|r| r.0.clone()).collect::<Vec<_>>());
    assert!(resealed.already.is_empty(), "{:?}", resealed.already);
    assert_eq!(before.len(), after.len());
    for (b, a) in before.iter().zip(&after) {
        assert_eq!((&b.0, &b.1, &b.2), (&a.0, &a.1, &a.2));
        let plain = open(&dev_kek(), &b.0, &b.4, &b.3).unwrap();
        assert_eq!(open(&other_kek(), &a.0, &a.4, &a.3), Some(plain));
        assert!(open(&dev_kek(), &a.0, &a.4, &a.3).is_none());
    }
    reboot.unwrap();
}

/// A row the old KEK does not open, sorted after a row it does, refuses the re-seal naming
/// that kid and leaves every row as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_reseal_refuses_a_key_the_old_kek_does_not_open_and_writes_no_row() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "resealrefuse").await;
    let (nonce, sealed) = seal(&other_kek(), "~stray", b"key").unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {schema}.signing_keys (kid, alg, sealed_key, nonce, public_jwk, status) \
         VALUES ('~stray', 'ES256', $1, $2, '{{}}'::jsonb, 'retired')"
    )))
    .bind(&sealed)
    .bind(&nonce)
    .execute(&pool)
    .await
    .unwrap();
    let before = key_rows(&pool, &schema).await;
    let third = SigningKek::parse(crate::KEK_ENV, &STANDARD.encode([7u8; 32])).unwrap();
    let refused = reseal_in(&pool, &schema, &dev_kek(), &third).await;
    let after = key_rows(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    assert_eq!(before.last().map(|r| r.0.as_str()), Some("~stray"));
    let err = format!(
        "{:#}",
        refused.expect_err("a key the old KEK does not open must refuse")
    );
    assert!(
        err.contains(&format!(
            "signing key ~stray in {schema}.signing_keys opens under neither \
             ACCOUNTS_SIGNING_KEK nor ACCOUNTS_SIGNING_KEK_NEW"
        )),
        "{err}"
    );
    assert_eq!(before, after);
}

/// The same KEK as old and new is refused naming both variables, and no row is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_reseal_refuses_the_same_kek_and_writes_no_row() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "resealsame").await;
    let before = key_rows(&pool, &schema).await;
    let refused = reseal_in(&pool, &schema, &dev_kek(), &dev_kek()).await;
    let after = key_rows(&pool, &schema).await;
    drop_schema(&pool, &schema).await;

    let err = format!("{:#}", refused.expect_err("the same KEK must refuse"));
    assert!(
        err.contains("ACCOUNTS_SIGNING_KEK and ACCOUNTS_SIGNING_KEK_NEW hold the same KEK"),
        "{err}"
    );
    assert!(!before.is_empty());
    assert_eq!(before, after);
}

/// A table with one row under the old KEK and one already under the new (built here by a
/// rotation under the new KEK; a still-running accounts that rotates under the old KEK after a
/// re-seal leaves the same mix) re-seals the first, leaves the second as it was and reports it
/// as `already`; every row then opens under the new KEK and a boot under it accepts the table.
#[tokio::test(flavor = "multi_thread")]
async fn a_reseal_finishes_a_mixed_table_and_reports_the_keys_already_moved() {
    let Some(pool) = test_pool().await else { return };
    let schema = booted_schema(&pool, "resealmixed").await;
    let old_kid = key_rows(&pool, &schema).await[0].0.clone();
    let rotated = signing_keys::rotate_signing_key(&pool, &schema, &other_kek())
        .await
        .unwrap();
    let before = key_rows(&pool, &schema).await;
    let resealed = reseal_in(&pool, &schema, &dev_kek(), &other_kek()).await.unwrap();
    let after = key_rows(&pool, &schema).await;
    let reboot = migrate_signing_keys(&pool, &schema, &other_kek()).await;
    drop_schema(&pool, &schema).await;

    assert_eq!(rotated.retiring_kid, old_kid);
    assert_eq!(resealed.kids, vec![old_kid.clone()]);
    assert_eq!(resealed.already, vec![rotated.active_kid.clone()]);
    assert_eq!(before.len(), 2);
    for (b, a) in before.iter().zip(&after) {
        assert_eq!((&b.0, &b.1, &b.2), (&a.0, &a.1, &a.2));
        assert!(
            open(&other_kek(), &a.0, &a.4, &a.3).is_some(),
            "{} not under the new KEK",
            a.0
        );
        if a.0 == rotated.active_kid {
            assert_eq!(b, a, "a key already under the new KEK was rewritten");
        } else {
            let plain = open(&dev_kek(), &b.0, &b.4, &b.3).unwrap();
            assert_eq!(open(&other_kek(), &a.0, &a.4, &a.3), Some(plain));
        }
    }
    reboot.unwrap();
}

/// The public entry parses both KEKs before it touches the database, each error naming its
/// own variable and never the value.
#[tokio::test]
async fn the_reseal_entry_refuses_a_missing_or_malformed_kek_by_name() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    let dev = os(testdb::DEV_ACCOUNTS_SIGNING_KEK);
    let missing_new = crate::reseal_signing_keys(&pool, dev.clone(), None).await.unwrap_err();
    assert!(missing_new
        .to_string()
        .starts_with("ACCOUNTS_SIGNING_KEK_NEW is required"));
    let bad_new = crate::reseal_signing_keys(&pool, dev, os("c2VjcmV0"))
        .await
        .unwrap_err();
    let bad_new = format!("{bad_new:#}");
    assert!(bad_new.starts_with("invalid ACCOUNTS_SIGNING_KEK_NEW:"), "{bad_new}");
    assert!(!bad_new.contains("c2VjcmV0"), "{bad_new}");
    let bad_old = crate::reseal_signing_keys(&pool, os("c2VjcmV0"), None)
        .await
        .unwrap_err();
    assert!(format!("{bad_old:#}").starts_with("invalid ACCOUNTS_SIGNING_KEK:"));
}
