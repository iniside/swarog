//! Bearer and api-key admission: the single credential gate both fronts share.

use std::time::Duration;

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use opsapi::{AuthReq, Identity, Status};

use crate::error_response;
use crate::keys::KeyDenial;
use crate::verifier::{SessionVerifier, VerifyUnavailable};

/// The default whole-credential-admission deadline (`CREDENTIAL_ADMISSION_TIMEOUT_MS`)
/// bounding the front door's api-key check + session verify on BOTH planes. The
/// underlying `edge::Client` bounds only the DIAL (5s), NOT the RPC round-trip, so a
/// hung apikeys/accounts backend would otherwise pin the per-key flight lock and the
/// global lookup permits forever — every request behind it shedding 503. This budget
/// makes the whole admission fail-closed within a bounded time; a fired timeout maps
/// into the EXISTING Unavailable class (503 / player `Unavailable` envelope), never a
/// new status. The front processes' `main.rs` parse `CREDENTIAL_ADMISSION_TIMEOUT_MS`
/// and override it via [`crate::Gateway::with_admission_budget`]; the module never reads env.
pub(crate) const DEFAULT_ADMISSION_BUDGET: Duration = Duration::from_millis(5000);

/// The ONE bearer admission: for an `AuthReq::Player` op (or a `/push` dial) the token is
/// required and verified, and only the VERIFIED player_id becomes an [`Identity`];
/// `AuthReq::None` runs with [`Identity::none`].
///
/// UNBUDGETED on purpose. [`crate::FrontDoor::admit`] wraps its key check and this call in ONE
/// `timeout` so a hung key lookup and a hung session verify share a single deadline; a
/// timeout of its own here would nest a second deadline inside that one and break the
/// invariant. Every other caller applies the budget at its own call site.
pub(crate) async fn verify_bearer(
    verifier: &dyn SessionVerifier,
    bearer: Option<&str>,
    auth: AuthReq,
) -> Result<Identity, AdmissionDenial> {
    match auth {
        AuthReq::Player => {
            let Some(token) = bearer else {
                return Err(AdmissionDenial::MissingBearer);
            };
            match verifier.verify(token).await {
                Ok(Some(pid)) => Ok(Identity::player(pid)),
                Ok(None) => Err(AdmissionDenial::InvalidSession),
                Err(VerifyUnavailable) => Err(AdmissionDenial::SessionUnavailable),
            }
        }
        AuthReq::None => Ok(Identity::none()),
    }
}

/// Why the front refused a request at the credential-admission seam ([`crate::FrontDoor::admit`]).
/// One evaluation serves BOTH planes; each front renders this into its own response
/// grammar (an HTTP status via [`Status::http`], or the player `{status, err}` envelope),
/// so the api-key/session/timeout → status mapping cannot drift between planes and adds
/// no status class the fronts didn't already use.
pub(crate) enum AdmissionDenial {
    /// The api-key check refused the request (missing / invalid / policy miss / the
    /// verifier itself unavailable — see [`KeyDenial`]).
    Key(KeyDenial),
    /// An `AuthReq::Player` op arrived with no bearer token.
    MissingBearer,
    /// The bearer was definitively rejected by the session verifier.
    InvalidSession,
    /// The session verifier could not answer (accounts outage / load-shed).
    SessionUnavailable,
    /// The whole admission (api-key + session) exceeded the admission budget — a hung
    /// backend. Rendered in the SAME `Unavailable` class as a verifier outage.
    Timeout,
}

impl AdmissionDenial {
    /// The domain [`Status`] each front maps to its transport code — reusing ONLY the
    /// classes the fronts already emit (Unauthorized / Forbidden / Unavailable).
    pub(crate) fn status(&self) -> Status {
        match self {
            AdmissionDenial::Key(k) => k.status(),
            AdmissionDenial::MissingBearer | AdmissionDenial::InvalidSession => {
                Status::Unauthorized
            }
            AdmissionDenial::SessionUnavailable | AdmissionDenial::Timeout => Status::Unavailable,
        }
    }

    /// The plane-independent denial message.
    pub(crate) fn message(&self) -> &'static str {
        match self {
            AdmissionDenial::Key(k) => k.message(),
            AdmissionDenial::MissingBearer | AdmissionDenial::InvalidSession => "unauthorized",
            AdmissionDenial::SessionUnavailable => "session verification unavailable",
            AdmissionDenial::Timeout => {
                "credential admission timed out (CREDENTIAL_ADMISSION_TIMEOUT_MS)"
            }
        }
    }
}

/// Extracts the token from an `Authorization: Bearer <token>` header, or `None`.
pub(crate) fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    v.strip_prefix("Bearer ").map(str::to_string)
}

/// Extracts the API key from the `X-Api-Key` header, or `None` (header names match
/// case-insensitively). A non-UTF-8 value reads as absent — it cannot match any key.
pub(crate) fn api_key_header(headers: &HeaderMap) -> Option<String> {
    headers.get("x-api-key")?.to_str().ok().map(str::to_string)
}

/// Writes an [`AdmissionDenial`] as its HTTP response: the denial's domain [`Status`]
/// mapped to its HTTP code (401/403/503) with the plane-independent message — the same
/// codes and bodies the pre-admit split paths (key check + `authenticate`) produced.
pub(crate) fn admission_denial_response(denial: &AdmissionDenial) -> Response {
    let code = StatusCode::from_u16(denial.status().http())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    error_response(code, denial.message())
}
