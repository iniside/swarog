# QUIC datagrams per call: count them by frame type, then cut them

Status: approved (owner 2026-12-04: "no to zrob")

## Context

Owner, 2026-12-04: "zacznij claude od QUIC ... QUIC mialbys naszym docelowym API do laczenia sie dedykowanych
serwerow (dla gier) i graczy, a w tej chwili to nasz najslabszy punkt", and "najpierw ... syscalle". Same-host
deployment is a real deployment shape, so loopback cost counts as server cost (owner, same day). Target:
[throughput on one server core](../todo/performance.md).

Measured: in the native profile of `run/loadgen/20261204-165849` (server on CPU 47, one worker) QUIC UDP sends
(`quinn_udp` → `WSASendMsg`) are 11.6% of server CPU and UDP receives 4.4%, while QUIC carries about 30% of ops.
On Linux (`run/loadgen/20261204-102327`, performance.md Notes) the server sent about 3.4 and received about 3.6
datagrams per QUIC call. These are host-namespace counters, but in that run the generators were on a bridge network
(quic-dedicated-runtime Step 1 amendment), so they count the server's sockets, not both ends of each datagram. One request and one response should need about 1 + 1 plus a share of ACKs. Which frames
fill the extra datagrams is not known: candidates from reading quinn-proto 0.11.19 are a standalone ACK of the
request (`max_ack_delay` 25 ms default is shorter than the ~270 ms handler latency at saturation), a standalone
MAX_STREAMS_BIDI per closed stream, and the ACK exchange `stopped()` waits for (`core/edge/src/player.rs:655-656`).
Guessing the lever is how the last QUIC plan nearly regressed, so this plan measures first.

Research (2026-12-04): quinn-udp 0.5.16 on Windows sends one `WSASendMsg` per transmit and uses USO only for
several datagrams of one connection (`quinn-udp-0.5.16/src/windows.rs:391-410`); receive is one `WSARecvMsg` per
datagram (`windows.rs:441`, `BATCH_SIZE = 1`), URO off. So on Windows datagrams ≈ syscalls, and every datagram
we do not send saves a send on one side and a receive on the other.

`quinn::ConnectionStats` (`quinn-proto-0.11.19/src/connection/stats.rs`) already counts per connection
`udp_tx`/`udp_rx` (`datagrams`, `ios`) and `frame_tx`/`frame_rx` per frame type. `core/edge/src/quic_metrics.rs`
already keeps a per-role ledger of live and ended connections and exports two values from `stats()`.
Unlike `netns_udp_*` (Linux only, namespace-wide), these are per process and work on Windows.

Overlap: no module, contract, event, topic or admin change. Only `core/edge` (metrics) and the native loadgen run.

## Invariants every step keeps

- One rollout at a time: check for cargo, rustc and loadgen processes before any build or run.
- No `cargo fmt`; hand-format.
- The ledger's exactly-once rule holds for every new series: a connection counts once, live or ended, under the
  one ledger mutex (`quic_metrics.rs` `Ledger`).
- Existing series keep their names, labels and meaning.
- No test races a real clock.

## Step 1 — per-role datagram, I/O and frame counters [opus]

(a) `core/edge/src/quic_metrics.rs` (the `Ledger` pick, `LossCollector` or its successor, module header),
`core/edge/src/quic_metrics` tests (wherever the existing collector tests live).
(b) So one run says how many datagrams, send syscalls and frames of each type a QUIC call costs. Receive
syscalls are not visible per connection (quinn-udp receives at the endpoint); on Windows they equal received
datagrams (batch size 1).
(c) The ledger keeps a fixed vector of values per connection instead of `[u64; 2]`; the same live+ended summing
and exactly-once move apply to all of them. New series, all labeled `{role}` plus `{dir}` (`tx`/`rx`):
`edge_quic_udp_datagrams_total` and `edge_quic_frames_total{role,dir,frame}` for every `FrameStats` field
(snake_case frame names; `handshake_done` is a `u8`), from one table in code, not repeated. Plus
`edge_quic_udp_send_ios_total{role}` from `udp_tx.ios` only: one per transmit, so one `WSASendMsg`/`sendmsg`.
`udp_rx.ios` is not exported (quinn counts it per handled packet, `quinn-proto connection/mod.rs:2283`, not per
syscall). The new ledger values replace `loss_and_congestion` and the two-slot `ended`/`totals`; there is one
ledger and one collector, no second one beside the old. Every series exists from the first
scrape for both roles. Lost/congestion series unchanged. The module header lists the new series.
Tests (in-step): the collector renders every new series for both roles; over a real player connection with a
known number of calls the tx/rx datagram and `stream` frame values grow by at least that many and stay after the
connection ends; on the receive side a request may share a datagram
with an ACK, so assert received datagrams ≥ calls and received `stream` frames ≥ calls (no process-global delta assertions that parallel tests could satisfy; assert on the values
this connection contributes, as the existing loss test does). `cargo test -p edge` for the touched code.

## Step 2 — native measurement run [main session]

(a) `run/loadgen/<ts>/`, `docs/todo/performance.md` Notes.
(b) The per-call breakdown the next plan picks its lever from.
(c) Same command as `run/loadgen/20261204-165849` (native, server pinned to one core, unprofiled). From the
`counters_delta` in `report.json` for `role="player"` (a series missing there had a zero delta) divided by the QUIC
front's calls from the op reports: datagrams out/in per call, send ios per call, and per-call frames by type.
Per-connection frames (`crypto`, `new_connection_id`, `retire_connection_id`, `handshake_done`, `ping`,
`connection_close`) are reported per connection, with the calls/connections ratio stated. Record them in Notes. Then stop and bring the owner the levers the numbers point at
(candidates: ACK frequency / `max_ack_delay`, MAX_STREAMS batching via a larger stream window, the `stopped()`
wait, the cross-runtime hops between `swarog-quic` and the main runtime) as a decision list. No lever is
implemented in this plan.

## Owner questions

None before Step 1.
