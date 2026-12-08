//! The `/push` WebSocket client the `[PH*]` assertions drive, plus the backplane
//! injector one of them addresses a group with.
//!
//! The client is deliberately thin: it speaks the exact frames
//! `modules/gateway`'s `ServerFrame`/`ClientFrame` serialize, so an assertion reads the
//! same JSON a real client would and a rename on either side surfaces as a failed
//! assertion rather than a silently ignored frame.
//!
//! Every read is bounded by a caller-supplied deadline and every wait is a poll on a
//! FRAME, never a sleep: a push message has no id and no redelivery, so a proof that
//! slept and then looked would be racing the socket rather than observing it.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use base64::Engine;
use edge::DevCA;
use futures::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// One server→client frame, in the shape the front serializes it.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// The handshake succeeded and the front minted this connection id.
    Ack { connection_id: u64 },
    /// A delivered `push::Message`; `payload` is the producer's bytes, base64-decoded.
    Message {
        hub: String,
        topic: String,
        payload: Vec<u8>,
    },
    /// The answer to the `invoke` with the same `id`: the player-plane `{status, err,
    /// value?}` envelope.
    Result { id: i64, response: serde_json::Value },
    /// The typed close, carrying the code a client dispatches on.
    Close { code: String, retryable: bool },
    /// Anything this harness does not model — kept whole so a failure message can show it.
    Other(String),
}

impl Frame {
    pub fn topic(&self) -> Option<&str> {
        match self {
            Frame::Message { topic, .. } => Some(topic.as_str()),
            _ => None,
        }
    }

    /// The `player_id`/`online` pair of a `push.presence` payload.
    pub fn presence(&self) -> Option<(String, bool)> {
        let Frame::Message { topic, payload, .. } = self else {
            return None;
        };
        if topic != PRESENCE_TOPIC {
            return None;
        }
        let value: serde_json::Value = serde_json::from_slice(payload).ok()?;
        Some((
            value.get("player_id")?.as_str()?.to_string(),
            value.get("online")?.as_bool()?,
        ))
    }

    fn parse(text: &str) -> Frame {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
            return Frame::Other(text.to_string());
        };
        match value.get("type").and_then(|v| v.as_str()) {
            Some("ack") => match value.get("connection_id").and_then(|v| v.as_u64()) {
                Some(connection_id) => Frame::Ack { connection_id },
                None => Frame::Other(text.to_string()),
            },
            Some("message") => {
                let hub = value.get("hub").and_then(|v| v.as_str());
                let topic = value.get("topic").and_then(|v| v.as_str()).unwrap_or_default();
                let encoded = value.get("payload").and_then(|v| v.as_str()).unwrap_or_default();
                match (hub, base64::engine::general_purpose::STANDARD.decode(encoded)) {
                    (Some(hub), Ok(payload)) => Frame::Message {
                        hub: hub.to_string(),
                        topic: topic.to_string(),
                        payload,
                    },
                    _ => Frame::Other(text.to_string()),
                }
            }
            Some("result") => match (value.get("id").and_then(|v| v.as_i64()), value.get("response")) {
                (Some(id), Some(response)) if response.is_object() => Frame::Result {
                    id,
                    response: response.clone(),
                },
                _ => Frame::Other(text.to_string()),
            },
            Some("close") => Frame::Close {
                code: value
                    .get("code")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                retryable: value
                    .get("retryable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or_default(),
            },
            _ => Frame::Other(text.to_string()),
        }
    }
}

/// The topic the front publishes a presence transition under (`push_ws::PRESENCE_TOPIC`,
/// which is private to the module — spelled here because it reaches a client as the
/// frame's dispatch key).
pub const PRESENCE_TOPIC: &str = "push.presence";

/// One live `/push` connection.
pub struct PushClient {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    /// Frames read while [`PushClient::await_result`] waited for another id; `next_frame`
    /// yields them before reading the socket again, so an invoke never swallows a frame.
    buffered: VecDeque<Frame>,
}

impl PushClient {
    /// Dials `GET /push` on `ws_base` presenting the credentials in HEADERS — the path a
    /// native client takes. The hello-frame path exists for browsers, which cannot set
    /// headers on a WebSocket dial; both funnel into the same `handshake`.
    pub async fn connect(ws_base: &str, token: &str, api_key: &str) -> Result<PushClient> {
        let mut request = format!("{ws_base}/push")
            .into_client_request()
            .context("build the /push upgrade request")?;
        request.headers_mut().insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}")).context("bearer header")?,
        );
        request.headers_mut().insert(
            "x-api-key",
            HeaderValue::from_str(api_key).context("api key header")?,
        );
        let (stream, _response) = tokio_tungstenite::connect_async(request)
            .await
            .context("upgrade GET /push")?;
        Ok(PushClient {
            stream,
            buffered: VecDeque::new(),
        })
    }

    /// The next frame the front sends, within `budget`. `Ok(None)` means the socket ended
    /// (a close or a drop) and `Err` means the budget elapsed with the socket still open —
    /// the two are different findings, so they are different answers.
    pub async fn next_frame(&mut self, budget: Duration) -> Result<Option<Frame>> {
        if let Some(frame) = self.buffered.pop_front() {
            return Ok(Some(frame));
        }
        self.read_frame(budget).await
    }

    async fn read_frame(&mut self, budget: Duration) -> Result<Option<Frame>> {
        let deadline = Instant::now() + budget;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("no frame within {budget:?}");
            }
            match tokio::time::timeout(left, self.stream.next()).await {
                Err(_elapsed) => bail!("no frame within {budget:?}"),
                Ok(None) => return Ok(None),
                Ok(Some(Err(e))) => return Err(anyhow::anyhow!("websocket read: {e}")),
                Ok(Some(Ok(WsMessage::Text(text)))) => return Ok(Some(Frame::parse(text.as_str()))),
                Ok(Some(Ok(WsMessage::Binary(bytes)))) => {
                    return Ok(Some(Frame::parse(&String::from_utf8_lossy(&bytes))))
                }
                Ok(Some(Ok(WsMessage::Close(_)))) => return Ok(None),
                // Ping/Pong/raw: tungstenite answers a ping itself; neither is a hub frame.
                Ok(Some(Ok(_))) => continue,
            }
        }
    }

    /// The first frame satisfying `want` within `budget`, skipping every other one.
    ///
    /// Skipping matters: with `PUSH_PRESENCE=1` the front broadcasts every bind and
    /// departure on the fleet to every bound connection, so an assertion that demanded
    /// its message be the NEXT frame would fail on an unrelated connection elsewhere.
    pub async fn await_frame(
        &mut self,
        budget: Duration,
        want: impl Fn(&Frame) -> bool,
    ) -> Option<Frame> {
        let deadline = Instant::now() + budget;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.next_frame(left).await {
                Ok(Some(frame)) => {
                    if want(&frame) {
                        return Some(frame);
                    }
                }
                Ok(None) | Err(_) => return None,
            }
        }
    }

    /// The first `push::Message` on `topic` within `budget`.
    pub async fn await_topic(&mut self, topic: &str, budget: Duration) -> Option<Frame> {
        self.await_frame(budget, |frame| frame.topic() == Some(topic))
            .await
    }

    /// The first `push.presence` transition for `player` within `budget`.
    pub async fn await_presence(
        &mut self,
        player: &str,
        online: bool,
        budget: Duration,
    ) -> bool {
        self.await_frame(budget, |frame| {
            frame.presence().as_ref().is_some_and(|(id, up)| id == player && *up == online)
        })
        .await
        .is_some()
    }

    /// Sends one raw client→server frame.
    pub async fn send(&mut self, frame: serde_json::Value) -> Result<()> {
        self.stream
            .send(WsMessage::Text(frame.to_string().into()))
            .await
            .context("write a client frame")
    }

    /// Sends `{"type":"invoke","id":id,"method":method,"payload":payload}` without waiting
    /// for its result, so several invokes can be in flight on one socket.
    pub async fn send_invoke(
        &mut self,
        id: i64,
        method: &str,
        payload: serde_json::Value,
    ) -> Result<()> {
        self.send(serde_json::json!({
            "type": "invoke",
            "id": id,
            "method": method,
            "payload": payload,
        }))
        .await
    }

    /// The `response` envelope of the `result` carrying `id`, within `budget`. The buffer is
    /// scanned in arrival order: a matching `result` is removed and returned, a `close`
    /// reached first fails (and stays buffered). Otherwise the socket is read, and every
    /// other frame read meanwhile is buffered for later `next_frame`/`await_*`/`await_result`
    /// calls.
    pub async fn await_result(&mut self, id: i64, budget: Duration) -> Result<serde_json::Value> {
        let first = self.buffered.iter().position(|f| {
            matches!(f, Frame::Close { .. })
                || matches!(f, Frame::Result { id: got, .. } if *got == id)
        });
        if let Some(at) = first {
            if let Frame::Close { .. } = &self.buffered[at] {
                bail!(
                    "socket closed before the result of invoke {id}: {:?}",
                    self.buffered[at]
                );
            }
            if let Some(Frame::Result { response, .. }) = self.buffered.remove(at) {
                return Ok(response);
            }
        }
        let deadline = Instant::now() + budget;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("no result for invoke {id} within {budget:?}");
            }
            match self.read_frame(left).await? {
                Some(Frame::Result { id: got, response }) if got == id => return Ok(response),
                Some(frame @ Frame::Close { .. }) => {
                    self.buffered.push_back(frame.clone());
                    bail!("socket closed before the result of invoke {id}: {frame:?}");
                }
                Some(frame) => self.buffered.push_back(frame),
                None => bail!("socket ended before the result of invoke {id}"),
            }
        }
    }

    /// [`PushClient::send_invoke`] then [`PushClient::await_result`].
    pub async fn invoke(
        &mut self,
        id: i64,
        method: &str,
        payload: serde_json::Value,
        budget: Duration,
    ) -> Result<serde_json::Value> {
        self.send_invoke(id, method, payload).await?;
        self.await_result(id, budget)
            .await
            .map_err(|e| anyhow::anyhow!("{e:#} ({method})"))
    }

    /// Joins `group`, addressable as `push::Target::Group`. The verb is silent by design
    /// (there is no join ack), so a caller proves it landed by receiving a group-addressed
    /// message, never by assuming it was applied.
    pub async fn join(&mut self, group: &str) -> Result<()> {
        self.send(serde_json::json!({ "type": "join", "group": group })).await
    }

    /// Closes the socket cleanly, so the front sees a close rather than a reset.
    pub async fn disconnect(mut self) {
        let _ = self.stream.close(None).await;
    }
}

/// Injects one ORDERED batch straight into the front's inbound backplane face
/// (`push.deliver` on its internal mTLS edge), as `core/remote`'s sender does.
///
/// This is the only way to address a `Target::Group` from outside the front: no module
/// produces a group-addressed message (groups are a client-driven audience), so the
/// resolution path would otherwise ship with nothing executing it. The batch travels the
/// production codec, the production wire method and the production handler — only the
/// producer is the harness.
pub async fn deliver_batch(
    edge_addr: SocketAddr,
    ca_cert: &str,
    ca_key: &str,
    producer: u64,
    seq: u64,
    batch: &[push::Envelope],
) -> Result<()> {
    let ca = DevCA::load(ca_cert, ca_key).map_err(|e| anyhow::anyhow!("load edge CA: {e}"))?;
    let client = edge::Client::dial(edge_addr, &ca)
        .await
        .map_err(|e| anyhow::anyhow!("dial the front's internal edge at {edge_addr}: {e}"))?;
    let encoded = push::encode_batch(producer, seq, batch)
        .map_err(|e| anyhow::anyhow!("encode batch: {e}"))?;
    client
        .call_raw("push.deliver", &encoded)
        .await
        .map_err(|e| anyhow::anyhow!("push.deliver: {e}"))?;
    client.close();
    Ok(())
}

#[cfg(test)]
#[path = "pushws_tests.rs"]
mod tests;
