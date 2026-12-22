//! The dev seed's gate and insert, the client id shape, the grant and scope order and the
//! redirect URI rules.

use std::ffi::OsString;

use accountsapi::{
    grant_types, AgentAccounts as _, Auth as _, DEV_GAME_CLIENT_ID, MAX_CLIENT_ID_BYTES, SWAROG_AUDIENCE,
};
use lifecycle::Module as _;
use testdb::test_pool;

use super::{
    canonical_grants, canonical_scopes, dev_seed_from, listed_lines, migrate_dev_seed, new_client_id,
    redirect_uri_refusal, seed_dev_client, DEV_SEED_ENV, DEV_TRACKER_CLIENT_ID, MAX_REDIRECT_URI_BYTES,
};
use crate::store::Store;
use crate::tests::{cleanup_user, dev_kek, suffix, test_client, wired, GHOST_USER, PW};
use crate::Accounts;
use opsapi::Identity;

/// Held by every test here that touches the `dev-game` row, after `wired` (which takes
/// `GHOST_USER` for read): the migrate tests delete and reseed it committed, which a
/// rolled-back test would otherwise see mid-transaction.
static DEV_CLIENT_ROW: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn dev_seed_is_on_only_for_an_explicitly_truthy_value() {
    assert!(!dev_seed_from(None), "unset is off");
    for off in ["", "0", "false", "off", "yes"] {
        assert!(!dev_seed_from(Some(OsString::from(off))), "{off:?} is off");
    }
    for on in ["1", "true", "TRUE", "on", "On"] {
        assert!(dev_seed_from(Some(OsString::from(on))), "{on:?} is on");
    }
}

#[test]
fn dev_seed_on_is_what_init_read_and_off_when_init_never_ran() {
    assert!(!Accounts::new().dev_seed_on(), "no init is off");
    let off = Accounts::new();
    off.dev_seed.set(false).unwrap();
    assert!(!off.dev_seed_on(), "init read off");
    let on = Accounts::new();
    on.dev_seed.set(true).unwrap();
    assert!(on.dev_seed_on(), "init read on");
}

/// `init` reads `ACCOUNTS_DEV_SEED` into the switch `migrate` passes; no test process sets it,
/// so a real `register` + `init` on a fresh `wired` context leaves the switch off.
#[tokio::test]
async fn init_with_the_env_unset_reads_the_dev_seed_off() {
    let Some(pool) = test_pool().await else { return };
    assert!(
        std::env::var_os(DEV_SEED_ENV).is_none(),
        "the test process must not set {DEV_SEED_ENV}"
    );
    let (ctx, _svc) = wired(&pool).await;
    let accounts = Accounts::with_signing_kek(dev_kek());
    accounts.register(&ctx).unwrap();
    accounts.init(&ctx).unwrap();
    assert!(!accounts.dev_seed_on(), "init with the env unset reads the switch off");
}

#[test]
fn a_client_id_is_c_and_22_base64url_characters() {
    for _ in 0..32 {
        let id = new_client_id();
        assert_eq!(id.len(), 24, "{id}");
        assert!(id.len() <= MAX_CLIENT_ID_BYTES);
        assert!(id.starts_with("c_"), "{id}");
        assert!(
            id[2..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "{id}"
        );
    }
    assert_ne!(new_client_id(), new_client_id());
}

#[test]
fn grants_keep_the_contract_order_whatever_the_pick_order() {
    let picked = vec![
        grant_types::REFRESH_TOKEN.to_string(),
        grant_types::PASSWORD.to_string(),
    ];
    assert_eq!(
        canonical_grants(&picked),
        [grant_types::PASSWORD, grant_types::REFRESH_TOKEN]
    );
    assert!(canonical_grants(&[]).is_empty());
    let picked = vec!["offline_access".to_string(), "openid".to_string()];
    assert_eq!(canonical_scopes(&picked), ["openid", "offline_access"]);
}

#[test]
fn listed_lines_trims_drops_blanks_and_keeps_each_once() {
    let raw = " https://a.example/cb \r\n\n  \nhttps://b.example/cb\nhttps://a.example/cb\n";
    assert_eq!(listed_lines(raw), ["https://a.example/cb", "https://b.example/cb"]);
    assert!(listed_lines("").is_empty());
}

#[test]
fn a_redirect_uri_is_https_or_loopback_http_with_no_fragment() {
    let long = format!(
        "https://a.example/{}",
        "p".repeat(MAX_REDIRECT_URI_BYTES - "https://a.example/".len())
    );
    for ok in [
        "https://portal.example/callback",
        "https://portal.example:8443/cb?x=1",
        "http://localhost:3000/cb",
        "http://127.0.0.1/cb",
        "http://[::1]:9000/cb",
        long.as_str(),
    ] {
        assert_eq!(redirect_uri_refusal(ok), None, "{ok}");
    }
    let over = format!("{long}p");
    for refused in [
        "/relative/cb",
        "portal.example/cb",
        "http://portal.example/cb",
        "http://10.0.0.1/cb",
        "https://portal.example/cb#frag",
        "https://portal.example/cb#",
        "ftp://portal.example/cb",
        "custom:callback",
        over.as_str(),
    ] {
        assert!(redirect_uri_refusal(refused).is_some(), "{refused}");
    }
}

type DevClient = (String, Vec<String>, String);

async fn dev_client(conn: &mut sqlx::PgConnection) -> Vec<DevClient> {
    sqlx::query_as("SELECT display_name, grant_types, audience FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(DEV_GAME_CLIENT_ID)
        .fetch_all(conn)
        .await
        .unwrap()
}

/// In one rolled-back transaction, so a dev fleet's or a parallel test's dev client is never
/// touched.
#[tokio::test]
async fn the_dev_seed_inserts_the_dev_client_once_and_keeps_an_edited_row() {
    let Some(pool) = test_pool().await else { return };
    wired(&pool).await;
    let all: Vec<String> = ["password", "guest", "refresh_token"].map(String::from).to_vec();
    let _row = DEV_CLIENT_ROW.lock().await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(DEV_GAME_CLIENT_ID)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(dev_client(&mut tx).await.is_empty());

    seed_dev_client(&mut *tx).await.unwrap();
    let seeded = ("Dev game".to_string(), all.clone(), SWAROG_AUDIENCE.to_string());
    assert_eq!(dev_client(&mut tx).await, [seeded]);

    sqlx::query("UPDATE accounts.oidc_clients SET display_name = 'edited' WHERE client_id = $1")
        .bind(DEV_GAME_CLIENT_ID)
        .execute(&mut *tx)
        .await
        .unwrap();
    seed_dev_client(&mut *tx).await.unwrap();
    let kept = ("edited".to_string(), all, SWAROG_AUDIENCE.to_string());
    assert_eq!(
        dev_client(&mut tx).await,
        [kept],
        "a repeat seed inserts nothing and keeps the edit"
    );
    tx.rollback().await.unwrap();
}

/// The seeded id is the tracker CLI's profile-add default (`tools/tracker-cli/src/config.rs`
/// `DEFAULT_CLIENT_ID`, checked against this constant by apikeysctl's drift test).
#[test]
fn the_dev_tracker_client_id_is_the_tracker_cli_default() {
    assert_eq!(DEV_TRACKER_CLIENT_ID, "tracker-cli");
}

/// The dev seed's tracker CLI client: public, audience `swarog`, listing exactly the device and
/// refresh grants, so a device-code mint under it is allowed (with a refresh token) and a password
/// mint is not. In one rolled-back transaction like the test above.
#[tokio::test]
async fn the_dev_seed_inserts_the_public_tracker_cli_client_with_the_device_grant() {
    let Some(pool) = test_pool().await else { return };
    wired(&pool).await;
    let _row = DEV_CLIENT_ROW.lock().await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(DEV_TRACKER_CLIENT_ID)
        .execute(&mut *tx)
        .await
        .unwrap();

    migrate_dev_seed(true, &mut *tx).await.unwrap();
    let row: Option<(Vec<String>, String, bool)> = sqlx::query_as(
        "SELECT grant_types, audience, secret_digest IS NULL FROM accounts.oidc_clients WHERE client_id = $1",
    )
    .bind(DEV_TRACKER_CLIENT_ID)
    .fetch_optional(&mut *tx)
    .await
    .unwrap();
    let grants = vec![
        grant_types::REFRESH_TOKEN.to_string(),
        grant_types::DEVICE_CODE.to_string(),
    ];
    assert_eq!(row, Some((grants, SWAROG_AUDIENCE.to_string(), true)));

    let store = Store { pool: pool.clone() };
    let device = store
        .client_allows_tx(&mut tx, DEV_TRACKER_CLIENT_ID, Some(grant_types::DEVICE_CODE))
        .await
        .unwrap();
    assert!(
        device.is_some_and(|grants| grants.refresh_token),
        "a device mint is allowed and refreshes"
    );
    let password = store
        .client_allows_tx(&mut tx, DEV_TRACKER_CLIENT_ID, Some(grant_types::PASSWORD))
        .await
        .unwrap();
    assert!(password.is_none(), "the tracker CLI client lists no password grant");
    tx.rollback().await.unwrap();
}

/// The seeded dev client passes `AgentAccounts::issue_agent_session`'s client check: a parent
/// issues its agent a session under it. Seeds the row only when absent and deletes only a row
/// it seeded, so a dev fleet's dev client is never touched.
#[tokio::test(flavor = "multi_thread")]
async fn the_seeded_dev_client_issues_an_agent_session() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let _row = DEV_CLIENT_ROW.lock().await;
    let present: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts.oidc_clients WHERE client_id = $1)")
        .bind(DEV_GAME_CLIENT_ID)
        .fetch_one(&pool)
        .await
        .unwrap();
    seed_dev_client(&pool).await.unwrap();
    let pid = svc
        .register(
            format!("dev-agent-{}@test.local", suffix()),
            PW.into(),
            "DevAgentParent".into(),
            test_client(),
        )
        .await
        .unwrap()
        .user_id;
    let agent = svc
        .create_agent(Identity::user(&pid), "DevAgentBot".into())
        .await
        .unwrap();
    let issued = svc
        .issue_agent_session(Identity::user(&pid), agent.id.clone(), DEV_GAME_CLIENT_ID.to_string())
        .await;
    sqlx::query("DELETE FROM accounts.users WHERE id = $1::uuid")
        .bind(&agent.id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup_user(&pool, &pid).await;
    if !present {
        sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
            .bind(DEV_GAME_CLIENT_ID)
            .execute(&pool)
            .await
            .unwrap();
    }
    let issued = issued.map(|s| s.user_id);
    assert!(matches!(&issued, Ok(id) if *id == agent.id), "{issued:?}");
}

/// The switch `migrate` passes `ACCOUNTS_DEV_SEED` to: off (the default) inserts nothing, on
/// inserts the dev client. In one rolled-back transaction like the test above.
#[tokio::test]
async fn the_dev_seed_switch_inserts_the_dev_client_only_when_on() {
    let Some(pool) = test_pool().await else { return };
    wired(&pool).await;
    let _row = DEV_CLIENT_ROW.lock().await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(DEV_GAME_CLIENT_ID)
        .execute(&mut *tx)
        .await
        .unwrap();

    migrate_dev_seed(false, &mut *tx).await.unwrap();
    assert!(dev_client(&mut tx).await.is_empty(), "the switch off seeds nothing");

    migrate_dev_seed(true, &mut *tx).await.unwrap();
    assert_eq!(dev_client(&mut tx).await.len(), 1, "the switch on seeds the dev client");
    tx.rollback().await.unwrap();
}

/// The real `migrate` of an `Accounts` whose `init` read the switch on reseeds a deleted dev
/// client, which pins the value at the shipping call site. The delete is committed because
/// `migrate` runs on its own connection; the row stays afterwards, as on every dev fleet.
#[tokio::test]
async fn migrate_with_the_switch_on_reseeds_a_deleted_dev_client() {
    let Some(pool) = test_pool().await else { return };
    let (ctx, _svc) = wired(&pool).await;
    let _no_ghost = GHOST_USER.write().await;
    let _row = DEV_CLIENT_ROW.lock().await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(DEV_GAME_CLIENT_ID)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(dev_client(&mut conn).await.is_empty());

    let accounts = Accounts::with_signing_kek(dev_kek());
    accounts.dev_seed.set(true).unwrap();
    accounts.migrate(&ctx).await.unwrap();
    assert_eq!(
        dev_client(&mut conn).await.len(),
        1,
        "migrate with the switch on seeds the dev client"
    );
}

/// The real `migrate` of an `Accounts` whose `init` never ran passes the switch off and leaves
/// a deleted dev client deleted. The delete is committed like the test above's; the row is
/// reseeded before the assertion, so a failure never leaves the shared database without it.
#[tokio::test]
async fn migrate_with_the_switch_off_leaves_a_deleted_dev_client_deleted() {
    let Some(pool) = test_pool().await else { return };
    let (ctx, _svc) = wired(&pool).await;
    let _no_ghost = GHOST_USER.write().await;
    let _row = DEV_CLIENT_ROW.lock().await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(DEV_GAME_CLIENT_ID)
        .execute(&mut *conn)
        .await
        .unwrap();

    let migrated = Accounts::with_signing_kek(dev_kek()).migrate(&ctx).await;
    let after = dev_client(&mut conn).await;
    seed_dev_client(&mut *conn).await.unwrap();
    migrated.unwrap();
    assert!(after.is_empty(), "migrate with the switch off seeds nothing");
}
