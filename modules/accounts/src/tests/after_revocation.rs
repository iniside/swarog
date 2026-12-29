//! What leaves its caller something lasting is refused while a gateway may still take an access token from before
//! every session ended: right after a password change, a reset and a guest's registration.

use std::future::Future;

use accountsapi::{AgentAccounts as _, Profile as _, TOKEN_STATE_MAX_AGE};
use opsapi::Status;

use super::password_reset::{clean, hold_user, mailed_token, until_waiting};
use super::shop_session::email;
use super::*;
use crate::LoginClient;

const NEW: &str = "Another-1-pass";

/// Makes the newest user revocation of `user` `age` old.
pub(super) async fn age_revocations(pool: &PgPool, user: &str, age: Duration) {
    sqlx::query(
        "UPDATE accounts.token_revocations SET revoked_at = clock_timestamp() - make_interval(secs => $2) \
          WHERE user_id = $1::uuid",
    )
    .bind(user)
    .bind(age.as_secs_f64())
    .execute(pool)
    .await
    .unwrap();
}

fn outcome<T>(result: Result<T, Error>) -> Option<Status> {
    result.err().map(|e| e.status)
}

/// A user's agents: one to issue a session for, one they disabled.
struct Agents {
    live: String,
    disabled: String,
}

async fn agents(svc: &Service, user: &str) -> Agents {
    let make = || async {
        let made = svc.create_agent(Identity::user(user), "AfterRevBot".into()).await;
        made.unwrap().id
    };
    let (live, disabled) = (make().await, make().await);
    svc.disable_agent(Identity::user(user), disabled.clone()).await.unwrap();
    Agents { live, disabled }
}

/// How a link, a personal access token, an agent's session and an agent's enabling answer the user.
async fn lasting(svc: &Service, user: &str, agents: &Agents) -> [Option<Status>; 4] {
    let me = || Identity::user(user);
    let link = svc.link_identity(user, "epic", &format!("epic-{}", suffix())).await;
    let pat = svc
        .create_pat(me(), "cli".into(), "read".into(), None, 365, false)
        .await;
    let session = svc.issue_agent_session(me(), agents.live.clone(), test_client()).await;
    let enabled = svc.enable_agent(me(), agents.disabled.clone()).await;
    [outcome(link), outcome(pat), outcome(session), outcome(enabled)]
}

/// How many identities, personal access tokens and agent sessions the user has, and how many disabled agents.
async fn left(pool: &PgPool, user: &str) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM accounts.identities WHERE user_id = $1::uuid), \
                (SELECT count(*) FROM accounts.personal_access_tokens WHERE user_id = $1::uuid), \
                (SELECT count(*) FROM accounts.token_families f JOIN accounts.agents a ON a.agent_id = f.user_id \
                  WHERE a.parent_id = $1::uuid), \
                (SELECT count(*) FROM accounts.suspensions s JOIN accounts.agents a ON a.agent_id = s.user_id \
                  WHERE a.parent_id = $1::uuid)",
    )
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn clean_with_agents(pool: &PgPool, user: &str, email: &str) {
    sqlx::query(
        "DELETE FROM accounts.users WHERE id IN (SELECT agent_id FROM accounts.agents WHERE parent_id = $1::uuid)",
    )
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
    clean(pool, user, email).await;
}

/// Refused right after `end_sessions` with nothing written, and just before a gateway drops its oldest snapshot;
/// allowed once that is over.
async fn refused_until_no_gateway_can_be_behind<F: Future<Output = ()>>(
    svc: &Service,
    pool: &PgPool,
    user: &str,
    email: &str,
    end_sessions: F,
) {
    let agents = agents(svc, user).await;
    end_sessions.await;
    let at_once = lasting(svc, user, &agents).await;
    let text = svc
        .create_pat(Identity::user(user), "cli".into(), "read".into(), None, 1, false)
        .await
        .map(drop);
    let written = left(pool, user).await;
    age_revocations(pool, user, TOKEN_STATE_MAX_AGE - Duration::from_secs(10)).await;
    let late = lasting(svc, user, &agents).await;
    age_revocations(pool, user, TOKEN_STATE_MAX_AGE).await;
    let over = lasting(svc, user, &agents).await;
    let after = left(pool, user).await;
    clean_with_agents(pool, user, email).await;

    assert_eq!(at_once, [Some(Status::Unavailable); 4]);
    let text = text.unwrap_err().msg;
    assert!(
        text.contains("a new session has to wait") && text.contains("try again"),
        "{text}"
    );
    assert_eq!(written, (1, 0, 0, 1));
    assert_eq!(late, [Some(Status::Unavailable); 4]);
    assert_eq!(over, [None; 4]);
    assert_eq!(after, (2, 1, 1, 0));
}

async fn account(svc: &Service, email: &str) -> String {
    let made = svc
        .register(email.into(), PW.into(), "AfterRev".into(), test_client())
        .await;
    made.unwrap().user_id
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_lasting_right_after_a_password_change() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = email();
    let user = account(&svc, &email).await;
    refused_until_no_gateway_can_be_behind(&svc, &pool, &user, &email, async {
        let client = LoginClient::op(TEST_CLIENT_ID);
        svc.change_password(&user, PW.into(), NEW.into(), client).await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_lasting_right_after_a_reset() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = email();
    let user = account(&svc, &email).await;
    refused_until_no_gateway_can_be_behind(&svc, &pool, &user, &email, async {
        let token = mailed_token(&svc, &email).await;
        svc.reset_password_by_token(&token, NEW.into()).await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_lasting_right_after_a_guest_registers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = email();
    let user = svc.create_guest(test_client()).await.unwrap().user_id;
    refused_until_no_gateway_can_be_behind(&svc, &pool, &user, &email, async {
        let client = LoginClient::op(TEST_CLIENT_ID);
        svc.register_guest(&user, &email, PW.into(), "pl", client)
            .await
            .unwrap();
    })
    .await;
}

/// A session the user signs out ends alone, so the rest of what they do goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_single_session_signed_out_refuses_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = email();
    let user = account(&svc, &email).await;
    let agents = agents(&svc, &user).await;
    let other = svc.login(email.clone(), PW.into(), test_client()).await.unwrap();
    let sid = svc.tokens.verify_access(&other.token).await.unwrap().unwrap().sid;
    let ended = svc
        .revoke_session(Identity::user(&user), sid.clone())
        .await
        .unwrap()
        .revoked;
    let recorded: i64 =
        sqlx::query_scalar("SELECT count(*) FROM accounts.token_revocations WHERE family_id = $1::uuid")
            .bind(&sid)
            .fetch_one(&pool)
            .await
            .unwrap();
    let seen = lasting(&svc, &user, &agents).await;
    clean_with_agents(&pool, &user, &email).await;

    assert_eq!((ended, recorded), (true, 1));
    assert_eq!(seen, [None; 4]);
}

/// A link and a token that came while the sessions were ending wait for that commit and see its revocation.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_waited_for_the_end_of_the_sessions_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = email();
    let user = account(&svc, &email).await;
    let (mut gate, holder) = hold_user(&svc, &user).await;
    let link = tokio::spawn({
        let (svc, user) = (svc.clone(), user.clone());
        async move { svc.link_identity(&user, "epic", &format!("epic-{}", suffix())).await }
    });
    let pat = tokio::spawn({
        let (svc, me) = (svc.clone(), Identity::user(&user));
        async move { svc.create_pat(me, "cli".into(), "read".into(), None, 365, false).await }
    });
    until_waiting(&pool, holder, 2).await;
    svc.store.kill_user_families_tx(&mut gate, &user).await.unwrap();
    gate.commit().await.unwrap();
    let seen = (outcome(link.await.unwrap()), outcome(pat.await.unwrap()));
    let written = left(&pool, &user).await;
    clean(&pool, &user, &email).await;

    assert_eq!(seen, (Some(Status::Unavailable), Some(Status::Unavailable)));
    assert_eq!((written.0, written.1), (1, 0));
}
