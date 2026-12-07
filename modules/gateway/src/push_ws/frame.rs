//! The `/push` wire protocol: the frames both ends speak, the close codes a refusal
//! becomes, and the codecs that turn inbound bytes into them.

use std::sync::Arc;

use opsapi::Status;
use push::ConnId;
use serde_json::value::RawValue;

use crate::keys::KeyDenial;
use crate::{front_envelope, AdmissionDenial};

use super::limits::MAX_INVOKE_METHOD_BYTES;
use super::Credentials;

/// A client→server frame. An unknown `type` deserializes into [`ClientFrame::Other`],
/// which a LIVE connection ignores (a newer client speaking a verb this build does not
/// have stays connected) but which the HANDSHAKE rejects: the first frame is the one
/// place a client must speak this build's grammar.
#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ClientFrame {
    /// The handshake frame, carrying the credentials a browser cannot put in headers.
    Hello {
        #[serde(default)]
        token: Option<String>,
        #[serde(default)]
        api_key: Option<String>,
    },
    /// Adds this connection to a group, addressable as `push::Target::Group`.
    ///
    /// A join is NOT permission-checked and is not meant to be: any authenticated client
    /// may name any group, so a group addresses an audience, never a privilege. Nothing
    /// only some players may see can be addressed by group alone.
    Join { group: String },
    /// Removes this connection from a group. Membership also dies with the connection —
    /// it is per-process, is not restored on a reconnect, and the client rejoins.
    Leave { group: String },
    #[serde(other)]
    Other,
}

/// The `type` of an inbound frame, read before anything else is parsed so an `invoke` can
/// be told apart from the verbs [`ClientFrame`] carries.
#[derive(serde::Deserialize)]
pub(crate) struct Kind<'a> {
    #[serde(rename = "type", borrow)]
    pub(crate) kind: std::borrow::Cow<'a, str>,
}

/// `{"type":"invoke","id":…,"method":…,"payload":{…}}`: one player op over this socket,
/// answered by a `result` frame with the same `id`. Parsed apart from [`ClientFrame`]
/// because a `RawValue` does not deserialize inside an internally tagged enum.
#[derive(serde::Deserialize)]
pub(crate) struct InvokeFrame {
    pub(crate) id: i64,
    pub(crate) method: String,
    #[serde(default)]
    pub(crate) payload: Option<Box<RawValue>>,
}

/// The presence payload published on [`PRESENCE_TOPIC`](crate::push_ws::limits::PRESENCE_TOPIC).
#[derive(serde::Serialize)]
pub(crate) struct Presence<'a> {
    pub(crate) player_id: &'a str,
    pub(crate) online: bool,
}

/// A server→client frame.
#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ServerFrame<'a> {
    /// The handshake succeeded; the connection is registered under this id.
    Ack { connection_id: ConnId },
    /// One delivered [`push::Message`]. `payload` is base64 (standard alphabet): the
    /// producer's bytes are opaque to every layer between it and the client, so they are
    /// carried in the one JSON-safe encoding that survives non-UTF-8 content instead of
    /// being re-interpreted here.
    Message {
        hub: &'a str,
        topic: &'a str,
        payload: String,
    },
    /// The answer to the `invoke` with the same `id`: `handle_player`'s envelope verbatim.
    Result { id: i64, response: &'a RawValue },
    /// The connection is ending, and why.
    Close {
        code: CloseCode,
        retryable: bool,
        reason: &'a str,
    },
}

/// Why a connection is being closed. The client dispatches on this, so the names are a
/// contract; `retryable` is the only part it must act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CloseCode {
    /// No bearer, or one the session verifier definitively rejected at bind time; also
    /// sent on re-verify when the bearer now resolves to a different player.
    Unauthorized,
    /// No api key, or one the store definitively does not know.
    ApiKey,
    /// A credential verifier could not answer (accounts/apikeys blip, or the admission
    /// budget elapsed). Never a credential verdict.
    Unavailable,
    /// No credentials arrived within the handshake grace.
    HandshakeTimeout,
    /// A malformed handshake frame.
    Protocol,
    /// A client left [`PushLimits::invoke_max_in_flight`](crate::PushLimits::invoke_max_in_flight) refused invokes unread. Its
    /// `reason` text is also the body of the HTTP 503 an aggregate cap answers before the
    /// upgrade.
    Capacity,
    /// This player connected from more devices than the per-player cap allows and this
    /// was the oldest.
    Replaced,
    /// Re-verification stopped accepting the bind-time bearer — an expired token and a
    /// revoked session are indistinguishable here, hence retryable.
    SessionExpired,
    /// The process is stopping.
    Shutdown,
    /// A malformed `invoke` frame on a live connection.
    BadFrame,
    /// An inbound frame over [`PushLimits::max_frame_bytes`](crate::PushLimits::max_frame_bytes). Retryable: the reconnect
    /// restores every stream, and the request itself belongs on HTTP or QUIC.
    FrameTooLarge,
    /// No inbound frame, not even a pong, within [`PushLimits::liveness_timeout`](crate::PushLimits::liveness_timeout).
    LivenessTimeout,
}

impl CloseCode {
    /// Whether the client should reconnect. `false` means the connection failed for a
    /// reason a retry reproduces: reconnecting would spin.
    ///
    /// [`CloseCode::Replaced`] is deliberately NOT retryable even though a retry would
    /// succeed: the evicted device reconnecting would evict the next-oldest, and a pair
    /// of devices over the cap would evict each other forever.
    pub(crate) fn retryable(self) -> bool {
        match self {
            CloseCode::Unauthorized
            | CloseCode::ApiKey
            | CloseCode::Protocol
            | CloseCode::Replaced
            | CloseCode::BadFrame => false,
            CloseCode::Unavailable
            | CloseCode::HandshakeTimeout
            | CloseCode::Capacity
            | CloseCode::SessionExpired
            | CloseCode::Shutdown
            | CloseCode::FrameTooLarge
            | CloseCode::LivenessTimeout => true,
        }
    }

    /// The RFC 6455 close code carried on the protocol-level close frame, for a client
    /// that reads only that (a browser's `CloseEvent`).
    pub(crate) fn ws_code(self) -> u16 {
        match self {
            CloseCode::Unauthorized
            | CloseCode::ApiKey
            | CloseCode::Protocol
            | CloseCode::BadFrame => 1008,
            CloseCode::FrameTooLarge => 1009,
            CloseCode::Replaced | CloseCode::SessionExpired | CloseCode::LivenessTimeout => {
                1000
            }
            CloseCode::Unavailable | CloseCode::HandshakeTimeout | CloseCode::Capacity => 1013,
            CloseCode::Shutdown => 1001,
        }
    }

    pub(crate) fn reason(self) -> &'static str {
        match self {
            CloseCode::Unauthorized => "unauthorized",
            CloseCode::ApiKey => "missing or invalid api key",
            CloseCode::Unavailable => "credential verification unavailable",
            CloseCode::HandshakeTimeout => "no handshake within the grace period",
            CloseCode::Protocol => "malformed handshake frame",
            CloseCode::Capacity => "push capacity exhausted",
            CloseCode::Replaced => "replaced by a newer connection for this player",
            CloseCode::SessionExpired => "session no longer valid",
            CloseCode::Shutdown => "server shutting down",
            CloseCode::BadFrame => "malformed invoke frame",
            CloseCode::FrameTooLarge => "inbound frame over the size cap",
            CloseCode::LivenessTimeout => "no inbound frame within the liveness timeout",
        }
    }

    pub(crate) fn frame(self) -> String {
        serde_json::to_string(&ServerFrame::Close {
            code: self,
            retryable: self.retryable(),
            reason: self.reason(),
        })
        .expect("close frame serialization cannot fail")
    }
}

/// Maps a credential denial onto a close code. The one mapping both the bind-time
/// admission and the re-verify tick use, so `/push` cannot classify an outage as a
/// rejection on one path and not the other: an unavailable verifier NEVER becomes a
/// credential verdict.
pub(crate) fn close_for(denial: &AdmissionDenial) -> CloseCode {
    match denial {
        AdmissionDenial::Key(k) => match k {
            KeyDenial::Unavailable => CloseCode::Unavailable,
            _ => CloseCode::ApiKey,
        },
        AdmissionDenial::MissingBearer | AdmissionDenial::InvalidSession => {
            CloseCode::Unauthorized
        }
        AdmissionDenial::SessionUnavailable | AdmissionDenial::Timeout => CloseCode::Unavailable,
    }
}

pub(crate) fn parse_hello(bytes: &[u8]) -> Result<Credentials, Option<CloseCode>> {
    match serde_json::from_slice::<ClientFrame>(bytes) {
        Ok(ClientFrame::Hello { token, api_key }) => Ok(Credentials {
            bearer: token,
            api_key,
        }),
        // A group verb before the handshake is as wrong as an unknown one: the first frame
        // is the one place a client must speak this build's grammar, and nothing can be
        // joined by a connection with no identity.
        Ok(ClientFrame::Join { .. }) | Ok(ClientFrame::Leave { .. }) => {
            Err(Some(CloseCode::Protocol))
        }
        Ok(ClientFrame::Other) | Err(_) => Err(Some(CloseCode::Protocol)),
    }
}

/// Whether a socket read failed because the peer sent a frame or message over the
/// upgrade's size cap. axum wraps tungstenite's error opaquely, so the only way to tell
/// it apart is the downcast.
pub(crate) fn is_frame_too_large(err: axum::Error) -> bool {
    err.into_inner()
        .downcast::<tungstenite::Error>()
        .is_ok_and(|err| matches!(*err, tungstenite::Error::Capacity(_)))
}

/// Parses a frame already probed as `invoke`, refusing a malformed one and an over-long
/// method with [`CloseCode::BadFrame`].
pub(crate) fn parse_invoke(bytes: &[u8]) -> Result<InvokeFrame, CloseCode> {
    match serde_json::from_slice::<InvokeFrame>(bytes) {
        Ok(invoke) if invoke.method.len() <= MAX_INVOKE_METHOD_BYTES => Ok(invoke),
        _ => Err(CloseCode::BadFrame),
    }
}

/// Serializes the `result` frame for `id` around `response`, which is embedded as JSON.
pub(crate) fn result_frame(id: i64, response: &[u8]) -> Arc<str> {
    let fallback;
    let response: &RawValue = match serde_json::from_slice(response) {
        Ok(raw) => raw,
        Err(_) => {
            fallback = front_envelope(Status::Internal, "malformed backend response");
            serde_json::from_slice(&fallback).expect("a front envelope is JSON")
        }
    };
    Arc::from(
        serde_json::to_string(&ServerFrame::Result { id, response })
            .expect("result frame serialization cannot fail"),
    )
}
