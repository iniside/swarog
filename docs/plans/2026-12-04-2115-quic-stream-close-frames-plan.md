# QUIC player streams: close cleanly, send FIN with the response

Status: done (2026-12-04; Step 2 ended with no code change, see Step 3 numbers in `docs/todo/performance.md` Notes)

## Context

Measured in `run/loadgen/20261204-210758` (quic-datagrams-per-call Step 2, `docs/todo/performance.md` Notes):
per player QUIC call the server sends 4.41 datagrams and receives 3.62; it sends 1.01 STOP_SENDING, 0.61
RESET_STREAM and 1.92 STREAM frames and receives 1.00 STOP_SENDING. On Windows each datagram is one syscall.

Cause of STOP_SENDING (code read, quinn 0.11.11): both sides read one length-prefixed frame
(`serve_stream` → `read_frame_budgeted`, `core/edge/src/player.rs:600`; `PlayerClient` call →
`read_frame_max`, `player.rs:723`) and drop the `RecvStream` without reading the end of the stream; quinn's
`RecvStream` drop sends STOP_SENDING unless the reader saw the end. The client's STOP_SENDING arrives while
`respond` waits in `stopped()` (`player.rs:655-656`), and the server answers with RESET_STREAM when the reply
is not fully acknowledged yet.

STREAM 1.92 sent per call: `write_frame` is already one `write_all` (`core/edge/src/frame.rs:34-37`), then
`finish()` (`player.rs:654-655`). Hypothesis, not verified: `write_all` wakes the connection driver on the
`swarog-quic` thread (`quinn-0.11.11 src/send_stream.rs:165`), which can transmit the data before `finish()`
queues the FIN, so the FIN goes in its own packet. Responses larger than one packet are the other possible
cause. quinn 0.11 has no write-and-finish call.

Owner picked levers 1 and 2 of the decision list (2026-12-04). Scope: the player plane only. The internal edge
(`core/edge/src/server.rs:630-656`, `client.rs:133-137`) has the same shape; it goes to the owner after this plan.

## Invariants every step keeps

- One rollout at a time; no `cargo fmt`.
- Wire format unchanged: one length-prefixed request frame, one length-prefixed response frame, one stream per
  call. Both waits the server makes on the peer stay bounded by `grace`; the request byte budget is held exactly
  as now.
- Extra bytes after the frame are a malformed request (server) / malformed response (client), not ignored.
- `respond` still waits for the peer's acknowledgement before the in-flight guard drops (drain contract).
- No test races a real clock.

Effect accepted for this plan (plan review): today the client's STOP_SENDING ends the server's `stopped()` wait
at once. After Step 1 the wait ends only when the client acknowledges the reply, which a lone reply gets after
the client's `max_ack_delay` (25 ms default, `quinn-proto-0.11.19 transport_parameters.rs:60`). For that span
the stream task keeps its stream slot, in-flight guard and request budget (held until `respond` returns, as now,
only longer). In the loadgen a player connection makes about 0.4 calls/s, far below 128 streams per 25 ms, so
this plan accepts it and Step 3 measures it; a regression there goes back to the owner, together with the
options (client-triggered immediate ACK, or releasing the budget before `stopped()`).

## Step 1 — read each stream to its end on both sides [opus]

(a) `core/edge/src/player.rs` (`serve_stream`, the `PlayerClient` call), `core/edge/src/frame.rs` if a
shared helper is the cleanest place, their tests.
(b) No STOP_SENDING, and so no RESET_STREAM, on a normal call.
(c) After reading the frame, each side reads its receive half until quinn reports the end of the stream; one
extra byte is an error (server: treat as malformed, the existing `Ok(Err(_))` path; client: a stream/codec
error). On the server the end-of-stream read is inside the same `grace` timeout as the frame read. Paths that
already call `recv.stop` on purpose (rate limit, frame too large) keep it.
Tests (in-step): over a real player connection with N calls made through `PlayerClient::call`, the client connection's `stats()` shows 0
STOP_SENDING and 0 RESET_STREAM sent and received; a request with a trailing byte after the frame is rejected
and a response with one is an error; existing player and frame tests stay green. The test-only raw helpers in `player_tests.rs` (`raw_call`,
`raw_player_conn`) may keep dropping `recv`; they are not the measured client. `cargo test -p edge`.

## Step 2 — FIN in the response packet [opus]

(a) `core/edge/src/player.rs` (`respond`), `core/edge/src/quic_rt.rs` if the fix runs there, tests.
(b) One STREAM frame per small response instead of about two.
(c) First prove the cause: over a real player server (production `bind_endpoint`, so the `swarog-quic`
driver) with small replies, count STREAM frames the client receives per call from its `stats()`. If it is about
1, stop and report; the cause is response size and this step ends with no code change. If it is above 1, make
`write_all` and `finish()` happen with no driver transmit between them, for example by running the
write-and-finish on the QUIC runtime so the driver cannot run in between; `stopped()`, `grace` and the
in-flight guard keep their current meaning. Keep the cross-thread work no larger than today's (`write_all`
already wakes that thread). Tests: N sequential calls with a pinned small reply; client-received STREAM frames are
at most N plus a stated small tolerance for loss-recovery probes (PTO), and before the fix the same test shows
the split (state in the hand-off whether it did).

## Step 3 — native measurement [main session]

Same command as `run/loadgen/20261204-210758`. Report per call datagrams out/in, send ios, STOP_SENDING,
RESET_STREAM and STREAM frames, ops/s against that run, in `docs/todo/performance.md` Notes.

## Owner questions

None before Step 1.
