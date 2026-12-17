//! lorehub's service token: minted through accounts' `ServiceTokens` for the bridge client and lorehub's
//! audience, cached, and renewed when under [`RENEW_MARGIN`] remains (half the life of a short
//! token, see `reuse_for`) or loreserver refuses it. One cache serves the bridge's leader runs and
//! the admin provider (see [`TokenCache`]).

use std::sync::Arc;
use std::time::Duration;

use accountsapi::ServiceTokens;
use opsapi::Status;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::bridge::{BridgeConfig, Secret, CLIENT_ID_VAR, CLIENT_SECRET_VAR};

/// The bridge's setup is refused: the mint refused the client, or loreserver refused a renewed
/// token. Every call meets it until the operator fixes the setup, so a sweep stops at it.
#[derive(Debug)]
pub(crate) struct SetupError(pub(crate) String);

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SetupError {}

/// Whether `e` is a [`SetupError`].
pub(crate) fn is_setup_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<SetupError>().is_some()
}

/// A cached token is renewed once less than this remains of its life.
pub(crate) const RENEW_MARGIN: Duration = Duration::from_secs(120);

/// The least time a minted token is reused, however short its life.
pub(crate) const MIN_REUSE: Duration = Duration::from_secs(1);

/// The one token of lorehub's service client, shared on purpose by every caller in the process: the
/// bridge's leader runs and the admin provider's writes.
///
/// A refusal is a fact about the token, not about the call that met it: every caller sends the
/// same client's token for the same audience, so a mint refusal (`bearer`) or loreserver refusing
/// a renewed token (`refuse`) would meet every other caller too. So whichever caller meets it puts
/// [`State::Refused`] in place for all: an operator's write that hits it stops the bridge's runs
/// until the sweep period has passed, and a refusal the bridge met answers the operator's write at
/// once with the same setup error, without a mint or a loreserver call. A per-caller state would
/// let each one mint again on every call into a setup the operator must fix anyway.
///
/// The state lock is held across the mint, so concurrent callers that find no usable token wait
/// for one mint instead of each minting; each caller's own deadline bounds that wait.
pub(crate) struct TokenCache {
    mint: Arc<dyn ServiceTokens>,
    client_id: String,
    client_secret: Secret,
    audience: String,
    /// How long a setup error is answered before the mint is asked again: the sweep period.
    setup_retry: Duration,
    state: Mutex<State>,
}

enum State {
    Empty,
    Cached {
        token: Secret,
        renew_at: Instant,
    },
    /// The mint refused the bridge's setup; it is not asked again before `until`.
    Refused {
        reason: String,
        until: Instant,
    },
}

impl TokenCache {
    pub(crate) fn new(mint: Arc<dyn ServiceTokens>, config: &BridgeConfig) -> TokenCache {
        TokenCache {
            mint,
            client_id: config.client_id.clone(),
            client_secret: config.client_secret.clone(),
            audience: config.audience.clone(),
            setup_retry: config.sweep,
            state: Mutex::new(State::Empty),
        }
    }

    /// The cached token, or a fresh one when it is due for renewal or gone. A refused client
    /// (`Unauthorized`) or one without access to the audience (`Forbidden`) is a setup error:
    /// logged, answered without asking the mint until the sweep period has passed.
    pub(crate) async fn bearer(&self) -> anyhow::Result<Secret> {
        let mut state = self.state.lock().await;
        let now = Instant::now();
        match &*state {
            State::Cached { token, renew_at } if now < *renew_at => return Ok(token.clone()),
            State::Refused { reason, until } if now < *until => return Err(SetupError(reason.clone()).into()),
            _ => {}
        }
        let minted = self
            .mint
            .mint_service_token(
                self.client_id.clone(),
                self.client_secret.expose().to_owned(),
                self.audience.clone(),
            )
            .await;
        match minted {
            Ok(minted) => {
                let life = Duration::from_secs(u64::try_from(minted.expires_in_secs).unwrap_or(0));
                let token = Secret::new(minted.token);
                *state = State::Cached {
                    token: token.clone(),
                    renew_at: now + reuse_for(life),
                };
                Ok(token)
            }
            Err(e) if matches!(e.status, Status::Forbidden | Status::Unauthorized) => {
                let reason = if e.status == Status::Forbidden {
                    format!(
                        "lorehub bridge: client {} has no access to {}: grant it a global lorehub role holding read",
                        self.client_id, self.audience
                    )
                } else {
                    format!(
                        "lorehub bridge: accounts refused client {}: check {CLIENT_ID_VAR} and {CLIENT_SECRET_VAR}",
                        self.client_id
                    )
                };
                tracing::error!("{reason}");
                *state = State::Refused {
                    reason: reason.clone(),
                    until: now + self.setup_retry,
                };
                Err(SetupError(reason).into())
            }
            Err(e) => Err(anyhow::anyhow!("lorehub bridge: minting the service token failed: {e}")),
        }
    }

    /// loreserver refused `token`, a renewed one, again: a setup error (a token for an audience
    /// loreserver does not take, say). Answered like a refused mint, without minting, until the
    /// sweep period has passed.
    pub(crate) async fn refuse(&self, token: &Secret) {
        let mut state = self.state.lock().await;
        if matches!(&*state, State::Cached { token: cached, .. } if cached == token) {
            let reason = format!(
                "lorehub bridge: loreserver refused a fresh service token of client {} for {}: check that it takes that audience",
                self.client_id, self.audience
            );
            tracing::error!("{reason}");
            *state = State::Refused {
                reason,
                until: Instant::now() + self.setup_retry,
            };
        }
    }

    /// Drops `token` when it is still the cached one: loreserver answered it `UNAUTHENTICATED`.
    pub(crate) async fn reject(&self, token: &Secret) {
        let mut state = self.state.lock().await;
        if matches!(&*state, State::Cached { token: cached, .. } if cached == token) {
            *state = State::Empty;
        }
    }
}

/// How long a token with `life` left is reused: until [`RENEW_MARGIN`] remains, or half its life when
/// that is no more than twice the margin, and never less than [`MIN_REUSE`], so a short-lived token
/// is not minted again on every call.
fn reuse_for(life: Duration) -> Duration {
    let reuse = if life > 2 * RENEW_MARGIN {
        life - RENEW_MARGIN
    } else {
        life / 2
    };
    reuse.max(MIN_REUSE)
}
