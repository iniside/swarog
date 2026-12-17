//! The token cache on a paused clock: reuse until two minutes remain (half the life of a short
//! token, never less than [`MIN_REUSE`]), renewal on
//! `UNAUTHENTICATED`, a setup error answered without minting until the sweep period passed.

use super::bridge_config::{bridge_vars, config_of, AUDIENCE, SECRET};
use super::*;
use crate::bridge::{BridgeConfig, Secret, SWEEP_SECS_VAR};
use crate::token::{TokenCache, MIN_REUSE, RENEW_MARGIN};
use accountsapi::{ServiceToken, ServiceTokens};

/// A `ServiceTokens` answering from `answers` in order and recording each request.
#[derive(Default)]
pub(super) struct Mint {
    answers: Mutex<VecDeque<Result<ServiceToken, Error>>>,
    /// The mint records the request and never answers.
    stalled: bool,
    requests: Mutex<Vec<(String, String, String)>>,
}

impl Mint {
    pub(super) fn answering(answers: Vec<Result<ServiceToken, Error>>) -> Arc<Mint> {
        Arc::new(Mint {
            answers: Mutex::new(answers.into()),
            ..Mint::default()
        })
    }

    pub(super) fn stalled() -> Arc<Mint> {
        Arc::new(Mint {
            stalled: true,
            ..Mint::default()
        })
    }

    pub(super) fn calls(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

pub(super) fn token(value: &str) -> Result<ServiceToken, Error> {
    Ok(ServiceToken {
        token: value.into(),
        expires_in_secs: 900,
    })
}

#[async_trait]
impl ServiceTokens for Mint {
    async fn mint_service_token(
        &self,
        client_id: String,
        secret: String,
        audience: String,
    ) -> Result<ServiceToken, Error> {
        self.requests.lock().unwrap().push((client_id, secret, audience));
        if self.stalled {
            std::future::pending::<()>().await;
        }
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("the mint was asked more often than the test allows")
    }
}

pub(super) fn bridge_config(sweep_secs: u64) -> BridgeConfig {
    let mut vars = bridge_vars("http://127.0.0.1:1");
    vars.push((SWEEP_SECS_VAR, sweep_secs.to_string()));
    config_of(&vars).unwrap().unwrap()
}

fn shown(token: anyhow::Result<Secret>) -> String {
    token.unwrap().expose().to_owned()
}

#[tokio::test(start_paused = true)]
async fn a_token_is_reused_until_two_minutes_remain() {
    let mint = Mint::answering(vec![token("t1"), token("t2")]);
    let cache = TokenCache::new(mint.clone(), &bridge_config(60));
    assert_eq!(shown(cache.bearer().await), "t1");
    assert_eq!(
        *mint.requests.lock().unwrap(),
        vec![("lore-bridge".to_string(), SECRET.to_string(), AUDIENCE.to_string())]
    );
    tokio::time::advance(Duration::from_secs(900) - RENEW_MARGIN - Duration::from_secs(1)).await;
    assert_eq!(shown(cache.bearer().await), "t1");
    assert_eq!(mint.calls(), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(shown(cache.bearer().await), "t2");
    assert_eq!(mint.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_token_under_twice_the_margin_is_reused_for_half_its_life() {
    // 200 s is under 2 * RENEW_MARGIN: reused for 100 s, not until RENEW_MARGIN remains (80 s).
    let mint = Mint::answering(vec![
        Ok(ServiceToken {
            token: "t1".into(),
            expires_in_secs: 200,
        }),
        token("t2"),
    ]);
    let cache = TokenCache::new(mint.clone(), &bridge_config(60));
    assert_eq!(shown(cache.bearer().await), "t1");
    tokio::time::advance(Duration::from_secs(99)).await;
    assert_eq!(shown(cache.bearer().await), "t1");
    assert_eq!(mint.calls(), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(shown(cache.bearer().await), "t2");
    assert_eq!(mint.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_short_lived_token_is_reused_for_half_its_life() {
    let short = |value: &str, secs: i64| {
        Ok(ServiceToken {
            token: value.into(),
            expires_in_secs: secs,
        })
    };
    let mint = Mint::answering(vec![short("t1", 60), short("t2", 0), short("t3", 60)]);
    let cache = TokenCache::new(mint.clone(), &bridge_config(60));
    assert_eq!(shown(cache.bearer().await), "t1");
    tokio::time::advance(Duration::from_secs(29)).await;
    assert_eq!(shown(cache.bearer().await), "t1");
    assert_eq!(mint.calls(), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(shown(cache.bearer().await), "t2");
    // A token with no life left is still reused for the floor, not minted again on every call.
    assert_eq!(shown(cache.bearer().await), "t2");
    assert_eq!(mint.calls(), 2);
    tokio::time::advance(MIN_REUSE).await;
    assert_eq!(shown(cache.bearer().await), "t3");
    assert_eq!(mint.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_rejected_token_is_renewed_and_a_stale_rejection_keeps_the_new_one() {
    let mint = Mint::answering(vec![token("t1"), token("t2")]);
    let cache = TokenCache::new(mint.clone(), &bridge_config(60));
    let first = cache.bearer().await.unwrap();
    cache.reject(&first).await;
    assert_eq!(shown(cache.bearer().await), "t2");
    cache.reject(&first).await;
    assert_eq!(shown(cache.bearer().await), "t2");
    assert_eq!(mint.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_setup_error_is_not_minted_again_before_the_sweep_period() {
    for (refusal, names) in [
        (Error::forbidden("no access"), "has no access to"),
        (
            Error::new(Status::Unauthorized, "bad secret"),
            "accounts refused client",
        ),
    ] {
        let mint = Mint::answering(vec![Err(refusal), token("t1")]);
        let cache = TokenCache::new(mint.clone(), &bridge_config(60));
        for _ in 0..3 {
            let e = cache.bearer().await.expect_err("a setup error is answered");
            assert!(e.to_string().contains(names), "{e}");
        }
        assert_eq!(mint.calls(), 1);
        tokio::time::advance(Duration::from_secs(59)).await;
        assert!(cache.bearer().await.is_err());
        assert_eq!(mint.calls(), 1);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(shown(cache.bearer().await), "t1");
        assert_eq!(mint.calls(), 2);
    }
}

#[tokio::test(start_paused = true)]
async fn an_outage_is_minted_again_on_the_next_call() {
    let mint = Mint::answering(vec![Err(Error::unavailable("accounts down")), token("t1")]);
    let cache = TokenCache::new(mint.clone(), &bridge_config(60));
    assert!(cache.bearer().await.is_err());
    assert_eq!(shown(cache.bearer().await), "t1");
    assert_eq!(mint.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn concurrent_callers_without_a_token_wait_for_one_mint() {
    // The mint answers once; a second mint would panic the test.
    let mint = Mint::answering(vec![token("t1")]);
    let cache = TokenCache::new(mint.clone(), &bridge_config(60));
    let (a, b) = tokio::join!(cache.bearer(), cache.bearer());
    assert_eq!((shown(a), shown(b)), ("t1".to_string(), "t1".to_string()));
    assert_eq!(mint.calls(), 1);
}
